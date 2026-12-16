# Toy payments engine

Reads a CSV of transactions, applies them to client accounts, and prints the final account states as CSV.

## Usage

```sh
cargo run -- transactions.csv > accounts.csv
```

The input file is the only argument. Account states go to stdout; warnings and errors go to stderr. Building needs Rust 1.85 or newer (edition 2024); the tests need 1.88, for `proptest`.

## Assumptions

### Transactions

1. **Only deposits can be disputed.** A dispute holds funds the client received. A dispute on a withdrawal is ignored.
   *Rejected:* disputing withdrawals. Holding funds the client no longer has has no clear meaning.
2. **Disputes and chargebacks may make balances negative.** Example: deposit 10, withdraw 10, dispute the deposit. Available becomes -10, meaning the client owes that amount.
   *Rejected:* refusing a dispute when available funds are too low. It would let the deposit-withdraw-reverse fraud through.
3. **Withdrawals are checked against available funds, not total.** Held funds cannot be withdrawn.
4. **A dispute, resolve or chargeback refers to a transaction of its own client.** Transactions are looked up by client and ID together, so a row naming another client's transaction finds nothing and is ignored. One client's row can never move another client's funds.
5. **Each deposit goes through `Undisputed -> Disputed -> Resolved | ChargedBack`.** Resolved and ChargedBack are final, so a transaction cannot be disputed twice. A resolve or chargeback on a transaction that is not under dispute is ignored.
   *Rejected:* returning to `Undisputed` after a resolve. That allows endless dispute cycles on one deposit.
6. **A locked account rejects deposits and withdrawals.** Disputes, resolves and chargebacks on its earlier deposits are still processed. A freeze stops the client from moving money, not the bank from handling disputes.
   *Rejected:* ignoring every row after the chargeback.

### Transaction IDs

7. **IDs are checked within each client; uniqueness across clients is a guarantee of the input.** The spec states that transaction IDs are globally unique, and the engine relies on it without checking. Whatever produces the input must ensure it: the source of the file, or, in a server, the edge that accepts the streams. Within a client, a deposit or withdrawal whose ID was already used by an accepted transaction of that client is rejected, which catches a replayed row. If the guarantee is broken anyway, two clients may hold the same ID, and each client's disputes reach only its own transaction (rule 4).
   *Rejected:* checking across all clients. It re-checks what the input already guarantees, and once clients are split across workers it needs state shared by all of them, with an ID claimed before each command and released when the command is rejected (rule 8). See Scaling.

### Rejected rows

8. **A rejected row changes nothing and leaves no trace.** It is reported on stderr. This covers insufficient funds, a locked account, a repeated ID, an unknown transaction, an invalid dispute transition, arithmetic overflow, and malformed rows. A rejected row's ID is not reserved.
   *Rejected:* reserving the IDs of failed withdrawals. On valid input the output is the same either way, and it would add a "seen but never applied" state.
9. **Accounts are created only by accepted rows.** A client whose rows were all rejected does not appear in the output.
   *Rejected:* creating an account for any row that names a client, the literal reading of "if a client doesn't exist create a new record". That would contradict rule 8.
10. **Malformed rows are skipped, and processing continues.** Malformed means:
    - an unknown type, including one in a different case such as `Deposit`;
    - a deposit or withdrawal with a missing amount, or an amount of zero or less;
    - an amount with more than four decimal places, even trailing zeros such as `1.00000` (rejected, never rounded);
    - an amount that is not digits with an optional point between digits, such as `.5`, `5.`, `+1` or `1e5`;
    - an amount on a dispute, resolve or chargeback (an empty amount column, as in the spec's examples, is not an amount);
    - a client that is not a `u16` or a tx that is not a `u32`;
    - fewer than three or more than four fields, or bytes that are not UTF-8.

    Quotes have no special meaning, because the format never quotes fields, so a stray quote spoils only its own row.

11. **Fatal errors stop the program with a non-zero exit code and nothing on stdout.** They are a missing or extra argument, an unreadable file, and a missing or invalid header. Output or a warning that cannot be written is fatal too; stdout may then hold part of the output.

### Ordering and concurrency

12. **Each client's rows are processed in the order they arrive.** The input only guarantees order within a single file. If the engine served many concurrent streams sharing one bank, the order rows arrive in would be the truth. Real-time order across streams would have to be guaranteed upstream, for example by routing each client's rows through one stream.
    *Rejected:* treating each stream as its own bank. A client's deposits and disputes may come from different sources.

### Output

13. **Amounts are printed with four decimal places.**
14. **Account rows come in no particular order.** The spec allows any order, so the writer prints accounts in the order it is given them.
    *Rejected:* sorting by client. Runs would be reproducible, but the spec doesn't ask for it.

## Design

- **Money is a fixed-point `i64` counting units of 0.0001.** Arithmetic is exact and checked for overflow. The maximum is about 9.2 × 10¹⁴.
  - `Amount` is the amount on a row. It is always greater than zero, checked once when the row is parsed.
  - `Balance` is an account balance. It is signed, because balances may go negative (rule 2).
  - *Rejected:* `rust_decimal`. It takes twice the memory and accepts any precision, so amounts with more than four decimals would still need rejecting by hand.
- **Rows are parsed once, at the edge,** into a `Command`: the client, the tx ID, and a `Kind`: a deposit or a withdrawal with its amount, or a dispute, resolve or chargeback of an earlier deposit. Only deposits and withdrawals carry an amount, so a deposit without one, or a dispute with one, cannot be represented past the parser.
- **Whitespace is trimmed once, by the CSV reader** (`csv::Trim::All`), so `deposit, 1, 1, 1.0` parses. `Amount` itself rejects surrounding spaces, so trimming happens in exactly one place.
- **`Account` stores its client, `available`, `held`, `total` and `locked`.** Only `Account`'s own methods change balances, and each one keeps `total = available + held`. A property test checks that rule.
  - A deposit, dispute, resolve or chargeback returns the new account together with the deposit's new state, so the client book stores both or neither.
- **A `ClientBook` holds one client's account and transactions, and is the only way to change them.** No rule reaches past one client, because IDs are checked within a client (rule 7), so the client is the unit of consistency. The book writes the account and the transaction together after every check, so a rejected command changes nothing (rule 8). Code outside the domain sees only an `AccountSnapshot`, a copy of an account's fields, so it can read balances but not change them.
- **`TransactionProcessor`, in the engine, keeps one `ClientBook` per client** and hands each command to its client's book. It holds no rules.
- **One map per client from tx ID to a stored transaction.**
  - A deposit entry keeps its amount and `DepositState` (`Undisputed`, `Disputed`, `Resolved` or `ChargedBack`).
  - A withdrawal entry keeps nothing else. It is stored only so its ID counts as used.
  - The same map serves the uniqueness check within a client (rule 7) and the dispute lookup (rules 1 and 4).
- **The business rules stay free of I/O.** Only the CSV layer and `main` read or write, so the rules can be tested without files.

### Dependencies

- **`csv`** reads the input. It trims whitespace, accepts rows with three or four fields, a byte-order mark and Windows line endings, and gives each row's line number for warnings. Output doesn't use it, because no value ever needs quoting.
- **`thiserror`** derives `Display` and `Error` for the error types at compile time, and does nothing at run time.
- **`proptest`** is used only by tests, for the property tests below.

## Correctness

### Invalid states cannot be represented

Most bugs are ruled out by the types before any test runs:
- **An `Amount` is always above zero with at most four decimals.** Only its parser can create one, so a zero, negative or over-precise amount cannot reach the rules.
- **An amount and a balance are different types.** `Amount` is positive and `Balance` is signed, and a balance only changes by adding or subtracting an amount through checked arithmetic, so it cannot overflow silently.
- **`ClientId` and `TxId` are distinct types,** so a client cannot be passed where a transaction ID is expected.
- **A command's shape matches its kind.** Only deposits and withdrawals carry an amount, so a dispute with an amount, or a deposit without one, cannot exist past the parser.
- **A deposit's state is private.** It moves only through its own `dispute`, `resolve` and `chargeback`, which refuse any step outside `Undisputed -> Disputed -> Resolved | ChargedBack`, so no code can set a final state back or skip a step.
- **Only `Account`'s methods change balances,** and each keeps `total = available + held`. A deposit, dispute, resolve or chargeback returns the new account and the deposit's new state together, so the client book stores both or neither.
- **A client exists only after an accepted command.** `ClientBook::open` is its only constructor and takes the client's first command, so a book whose commands were all rejected cannot exist (rule 9).
- **Code outside the domain gets a copy,** an `AccountSnapshot`, so it can read balances but not change them. Only `run`, `run_concurrent`, `Partitioning` and their error type are public.

### Tests

- **Each rule has unit tests in the module that owns it.** `ClientBook` tests check the balances after every rejection (rule 8).
- **Property tests** (`proptest`) run random command sequences over a few clients and IDs, weighted so locked accounts, resolves, chargebacks and overflows actually happen. After every command, `total = available + held`. Removing any rejected command from a sequence changes no other command's result and no final balance, so a rejected command changes nothing (rule 8). Others check that every balance prints with exactly four decimals, that a positive balance parses back to the same amount, and that subtracting an added amount restores a balance.
- **Sample data runs through the real binary.** Each folder in `tests/fixtures/` holds an input, its expected accounts and its expected warnings, and `tests/cli.rs` runs the built binary on every folder, as the grader does. The first case is the spec's example.
- **Built test-first (TDD).** Each test was written before its code and seen failing for the expected reason, first against a stub that did nothing, then against bugs planted one at a time, to confirm it catches them.

## Efficiency

The input is read as a stream, one row at a time. All state is kept in memory:

| State | Worst case | Size |
|---|---|---|
| Accounts | 65,536 clients | about 2 MB |
| Stored transactions | 4.3 billion IDs | 100+ GB |

The limit is the stored transactions. Every deposit has to be kept, because the input allows disputes on any earlier deposit.

To handle the worst case, the transaction map would move to disk, in an embedded key-value store. That change stays inside the storage layer and leaves the business rules untouched.

*Rejected:*
- **A dispute window,** which forgets old deposits. It changes a business rule the input does not state.
- **Two passes over the file,** storing only deposits that are later disputed. A stream cannot be read twice.

## Scaling

The binary reads one file on one thread with `run`. The library also offers `run_concurrent`, which reads many streams at once, the way a server taking many TCP streams would. It is built and tested against `run`, but the binary does not use it (see Measured).

### Many streams: `run_concurrent`

- **Clients are split into fixed partitions, and partitions among workers.** A client's partition is `client_id % P`, and each partition is one `TransactionProcessor`. Worker `w` of `W` owns the partitions where `partition % W == w` and is the only thread that touches them, so workers share no mutable state and take no locks.
  *Rejected:* one worker per partition (changing `W` would move clients between partitions); one partition per client (65,536 processors, each with its own map).
- **Fixed partitions keep a client's place stable.** `W` can change without remapping any client, and a partition is the unit a server would move between workers or persist.
- **Each stream has its own reader thread and router.** The router sends each command to the worker that owns its partition, over one bounded channel per worker. A worker processes its channel in order, so a client's rows from one stream keep their order. Across streams, a client's rows are processed in the order their batches reach the worker; real-time order across streams has to be guaranteed upstream (rule 12).
- **Global ID uniqueness is trusted (rule 7),** so no worker needs another worker's IDs. Checking it would need a set shared by every worker, with an ID claimed before each command and released when the command is rejected. It is also the only check that would reach past one client, so trusting it is what keeps a `ClientBook` the unit every rule applies to.
- **Commands travel in batches of 256 per worker.** Sending one command at a time made one stream 5× slower than `run`: every send woke a parked worker for well under a microsecond of work. Batches of 64 were slower, and batches of 1,024 no faster.
- **A failure stops as little as it can, and stdout gets all or nothing.**
  - A stream that cannot be read, or has an invalid header, stops alone with `stream S: stopped: …`. The other streams continue, and the run succeeds.
  - A warning that cannot be written stops every stream, and the run returns the error.
  - A panic in any thread reaches the caller, before any output.
  - Accounts are written only after every thread has finished.
  - *Limit:* readers check for a failed run between rows, so a reader blocked in `read()` on an idle socket keeps the run open. Closing the socket, or async I/O, would end it.
- **Warnings name their stream** (`stream 0, line 4: rejected: …`) and are not in line order. A reader reports a skipped row at once, and a worker reports a rejection when it processes that row's batch.

### Measured

6 million rows (163 MB): 85% deposits, 10% withdrawals, 5% disputes and resolves, over 65,535 clients. Release build on an Apple M4 Pro with 12 cores, 256 partitions and 12 workers, 5 runs each. Every run printed the same accounts.

| Run | Time | Peak memory |
|---|---|---|
| `run` | 2.6–2.9 s | about 300 MB |
| `run_concurrent`, one stream | 1.35–1.36 s | about 300 MB |
| `run_concurrent`, the same rows in four streams split by client | 0.36–0.39 s | about 300 MB |

- **With one stream, the reader is the limit.** Two workers are as fast as twelve.
- **The binary keeps `run`.** On small files, threads only add start-up time (1.5 ms against 2.0 ms on the spec's example). With `run_concurrent`, warnings would lose their line order, and an invalid header would stop its stream instead of failing the run (rule 11).
- **A map per client costs `run` time.** Keeping each client's transactions in its own `ClientBook` made `run` about 25% slower (1.9 s to 2.6 s) and cut its memory by a quarter (410 MB to 310 MB). `run_concurrent` kept its time. It stays, because the client is the unit every rule applies to.
  *Rejected:* a `ClientBook` that only borrows from two maps shared by all clients. It keeps the speed, but the client's data is no longer its own.

### A long-running server (not built)

`run_concurrent` runs to completion: it returns once every stream has ended. A server that keeps streams open would reuse the routers and workers as they are:
- **Start, connect, shut down.** Start the workers once, give each new connection a router over the workers' channels, and on shutdown close the channels and collect each worker's processors.
- **Thousands of connections need async readers.** A thread per stream does not scale that far. Readers would become async tasks, and workers would stay threads. The CSV reader is synchronous, so this needs an async line reader or a bridge to threads.
- **A live stream sends its partial batches before it waits.** A batch is sent when it is full or when its stream ends, which is enough when the run ends. A live stream would send its partial batches right before a read that could block, so a quiet client's rows never wait for more traffic.
  *Rejected:* a flush timer (an idle reader never checks it); smaller batches (the 5× cost above).
- **Balances can be read while running,** with a "read accounts" job sent to every worker, answered in channel order.
- **Partitions can move between workers.** Stop routing to the partition, let its worker drain it, send its `TransactionProcessor` to the new worker, and resume. A client's order survives, because its rows were drained first.
- **State is saved per partition:** a snapshot of its processor plus a log of accepted commands. For unbounded growth, the transaction map moves to disk (see Efficiency).
- **One busy partition delays its worker's other partitions,** and a router waiting on one full channel stops feeding all workers. That is acceptable while a command takes well under a microsecond, and one client's rows cannot be split anyway.

## Safety and Errors

The compiler and linter enforce the no-panic policy:
- `unsafe` code is forbidden.
- `unwrap`, `expect`, `panic!` and slice indexing are denied outside tests.
- Arithmetic that could overflow is denied unless it goes through checked operations.

Every problem is one of three kinds, each with its own error type:

| Kind | Example | Result |
|---|---|---|
| Malformed row (rule 10) | unknown type, bad amount | skipped; a warning; processing continues |
| Rejected row (rule 8) | insufficient funds, locked account | state unchanged; a warning; processing continues |
| Fatal (rule 11) | invalid header, unreadable file, failed write | non-zero exit; one message on stderr |

- Warnings name the line, such as `line 4: rejected: insufficient available funds`, and go to stderr, so stdout carries only the account CSV.
- Write failures are reported, never dropped: output and warnings are flushed before success is returned.
- Nothing knowingly dangerous is done. The only errors ignored on purpose come after a fatal error: failing to print the error message or the last warnings. There is nowhere left to report them, and the exit code already says the run failed.

## With more time

- **The long-running server** described under Scaling, with async readers for thousands of connections.
- **A disk-backed transaction map,** for inputs whose transactions don't fit in memory (see Efficiency).
- **Quoted CSV fields.** The format never quotes, so quotes have no meaning today (rule 10), and a fully quoted file fails at its header.
- **A faster hasher** for the maps, such as FxHash or aHash. They give up the standard hasher's resistance to hash flooding, which a server reading input from outside would need.
- **One channel per partition,** with each worker choosing among its partitions' channels, so a busy partition no longer delays its worker's others. It would be fairer but not faster, since a worker still processes one command at a time, and it needs a dependency such as `crossbeam-channel` for `select`.
