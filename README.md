# Toy payments engine

Reads a CSV of transactions, applies them to client accounts, and prints the final account states as CSV.

## Usage

```sh
cargo run -- transactions.csv > accounts.csv
```

The input file is the only argument. Account states go to stdout; warnings and errors go to stderr. Building needs Rust 1.85 or newer (edition 2024); the tests need 1.88, for `proptest`.

## Assumptions

### Transactions

1. **Only deposits can be disputed.** A dispute holds funds the client received; one on a withdrawal is ignored.
   *Rejected:* disputing withdrawals. Holding funds the client no longer has has no clear meaning.
2. **Disputes and chargebacks may make balances negative.** Deposit 10, withdraw 10, dispute the deposit: available becomes -10, which the client owes.
   *Rejected:* refusing a dispute when available funds are too low. It would let the deposit-withdraw-reverse fraud through.
3. **Withdrawals are checked against available funds, not total.** Held funds cannot be withdrawn.
4. **A dispute, resolve or chargeback refers to a transaction of its own client.** Transactions are looked up by client and ID, so a row naming another client's transaction finds nothing and is ignored.
5. **Each deposit goes through `Undisputed -> Disputed -> Resolved | ChargedBack`.** Resolved and ChargedBack are final, so a deposit cannot be disputed twice. A resolve or chargeback on a deposit that is not under dispute is ignored.
   *Rejected:* returning to `Undisputed` after a resolve. That allows endless dispute cycles.
6. **A locked account rejects deposits and withdrawals,** but still processes disputes, resolves and chargebacks on its earlier deposits. A freeze stops the client from moving money, not the bank from handling disputes.
   *Rejected:* ignoring every row after the chargeback.

### Transaction IDs

7. **IDs are checked within each client; uniqueness across clients is trusted.** The spec guarantees globally unique IDs, so whatever produces the input must ensure it. Within a client, a deposit or withdrawal reusing the ID of an accepted transaction is rejected, which catches a replayed row. If the guarantee breaks anyway, each client's disputes still reach only its own transactions (rule 4).
   *Rejected:* checking across all clients. It re-checks a guarantee, and once clients are split across workers it needs a set shared by all of them, with each ID claimed before its command and released if the command is rejected.

### Rejected rows

8. **A rejected row changes nothing and leaves no trace** beyond a warning on stderr. This covers insufficient funds, a locked account, a repeated ID, an unknown transaction, an invalid dispute step, arithmetic overflow and malformed rows. A rejected row's ID stays free.
   *Rejected:* reserving the IDs of failed withdrawals. Valid input gives the same output either way, and it adds a "seen but never applied" state.
9. **Accounts are created only by accepted rows.** A client whose rows were all rejected is not in the output.
   *Rejected:* creating an account for any row that names a client, the literal reading of "if a client doesn't exist create a new record". It contradicts rule 8.
10. **Malformed rows are skipped, and processing continues.** Malformed means:
    - an unknown type, including one in a different case such as `Deposit`;
    - a deposit or withdrawal with a missing amount, or an amount of zero or less;
    - an amount with more than four decimal places, even trailing zeros such as `1.00000` (rejected, never rounded);
    - an amount that is not digits with an optional point between digits, such as `.5`, `5.`, `+1` or `1e5`;
    - an amount on a dispute, resolve or chargeback (an empty amount column, as in the spec's examples, is not an amount);
    - a client that is not a `u16` or a tx that is not a `u32`;
    - fewer than three or more than four fields, or bytes that are not UTF-8.

    Quotes have no special meaning, because the format never quotes fields, so a stray quote spoils only its own row.

11. **Fatal errors exit non-zero with nothing on stdout:** a missing or extra argument, an unreadable file, a missing or invalid header. Output or a warning that cannot be written is fatal too; stdout may then hold part of the output.

### Ordering

12. **Each client's rows are processed in the order they arrive.** With many streams, arrival order is the truth; real-time order across streams has to be guaranteed upstream, for example by sending each client's rows through one stream.
    *Rejected:* treating each stream as its own bank. A client's deposits and disputes may come from different sources.

### Output

13. **Amounts are printed with four decimal places.**
14. **Accounts come in no particular order,** as the spec allows: the writer prints them in the order it is given them.
    *Rejected:* sorting by client. Runs would be reproducible, but the spec doesn't ask for it.

## Design

- **Money is a fixed-point `i64` counting units of 0.0001,** exact and checked for overflow, up to about 9.2 × 10¹⁴. `Amount` (on a row, always positive) and `Balance` (on an account, signed because of rule 2) are separate types.
  *Rejected:* `rust_decimal`. It takes twice the memory and accepts any precision, so over-precise amounts would still need rejecting by hand.
- **Rows are parsed once, at the edge,** into a `Command`: the client, the tx ID and a `Kind` (a deposit or withdrawal with its amount, or a dispute, resolve or chargeback). Whitespace is trimmed once, by the CSV reader.
- **A `ClientBook` holds one client's account and transactions, and is the only way to change them.** No rule reaches past one client (rule 7), so the client is the unit of consistency. The book writes the account and the transaction together, after every check.
- **Each client's transactions are one map by tx ID.** A deposit keeps its amount and `DepositState`; a withdrawal keeps nothing and is stored only so its ID counts as used. The same map serves the ID check (rule 7) and the dispute lookup (rules 1 and 4).
- **`TransactionProcessor`, in the engine, keeps one `ClientBook` per client** and hands each command to its client's book. It holds no rules.
- **The rules are free of I/O.** Only the CSV layer and `main` read or write, so the rules are tested without files.

### Dependencies

- **`csv`** reads the input: it trims whitespace, accepts three or four fields per row, a byte-order mark and Windows line endings, and gives line numbers for warnings. Output doesn't use it, because no value ever needs quoting.
- **`thiserror`** derives `Display` and `Error` for the error types at compile time.
- **`proptest`** is used only by tests.

## Correctness

### Invalid states cannot be represented

- **An `Amount` is above zero with at most four decimals.** Only its parser creates one.
- **A balance changes only by adding or subtracting an `Amount` through checked arithmetic,** so it cannot overflow silently.
- **`ClientId` and `TxId` are distinct types,** so one cannot be passed for the other.
- **A command's shape matches its kind.** Only deposits and withdrawals carry an amount, so a dispute with one, or a deposit without one, cannot exist past the parser.
- **A deposit's state is private.** Only its own `dispute`, `resolve` and `chargeback` move it, and they refuse any step outside rule 5.
- **Only `Account`'s methods change balances,** and each keeps `total = available + held`. A deposit, dispute, resolve or chargeback returns the new account with the deposit's new state, so the book stores both or neither.
- **A client exists only after an accepted command.** `ClientBook::open` is its only constructor and takes the client's first command, so rule 9 holds by construction.
- **Code outside the domain reads an `AccountSnapshot`,** a copy it cannot use to change balances. The crate exports only `run` (the sequential run), the `concurrent` module (its `run` and `Partitioning`) and `RunError`.

### Tests

- **Each rule has unit tests in the module that owns it.** `ClientBook` tests check the balances after every rejection.
- **Property tests** run random command sequences, weighted so locked accounts, resolves, chargebacks and overflows actually happen. After every command, `total = available + held`; removing any rejected command changes no other result and no final balance (rule 8). Others check that balances print with four decimals and parse back, and that subtracting an added amount restores a balance.
- **Sample data runs through the real binary.** `tests/cli.rs` runs the built binary on each folder in `tests/fixtures/` (an input, its expected accounts and its expected warnings), as the grader does. The first case is the spec's example.
- **Built test-first.** Each test was written before its code and seen failing for the expected reason; bugs planted one at a time then confirmed it catches them.

## Efficiency

The input is read as a stream, one row at a time. All state is kept in memory:

| State | Worst case | Size |
|---|---|---|
| Accounts | 65,536 clients | about 2 MB |
| Stored transactions | 4.3 billion IDs | 100+ GB |

The limit is the stored transactions: every deposit is kept, because any earlier deposit can be disputed. For the worst case, the transaction map would move to disk, in an embedded key-value store. That change stays inside the storage layer and leaves the rules untouched.

*Rejected:* a dispute window, which forgets old deposits (it changes a rule the input does not state); two passes that store only disputed deposits (a stream cannot be read twice).

## Scaling

The binary reads one file on one thread with `sequential::run`. The library also offers `concurrent::run`, which reads many streams at once, the way a server taking many TCP streams would. It is tested against the sequential run, but the binary keeps the sequential one (see Measured).

### Many streams: `concurrent::run`

- **Clients map to fixed partitions, and partitions to workers.** A client's partition is `client_id % P`, and each partition is one `TransactionProcessor`. Worker `w` of `W` owns the partitions where `partition % W == w` and is the only thread that touches them, so workers share no mutable state and take no locks. `W` can change without remapping any client, and a partition is the unit a server would move or persist.
  *Rejected:* one worker per partition (changing `W` would remap clients); one partition per client (65,536 processors, each with its own map).
- **Each stream has its own reader thread and router.** The router sends each command to its partition's worker, over one bounded channel per worker, in batches of 256. A worker processes its channel in order, so a client's rows from one stream keep their order; across streams, rule 12 applies. Sending one command at a time made one stream 5× slower than `sequential::run`, because every send woke a parked worker.
- **No worker needs another worker's IDs,** because global uniqueness is trusted (rule 7).
- **A failure stops as little as it can, and stdout gets all or nothing.** A stream that cannot be read, or has an invalid header, stops alone with `stream S: stopped: …`, and the run succeeds. A warning that cannot be written stops every stream, and the run returns the error. A panic in any thread reaches the caller. Accounts are written only after every thread has finished.
  *Limit:* readers check for a failed run between rows, so a reader blocked in `read()` on an idle socket keeps the run open.
- **Warnings name their stream** (`stream 0, line 4: rejected: …`) and are not in line order: a reader reports a skipped row at once, and a worker reports a rejection when it processes that row's batch.

### Measured

6 million rows (163 MB): 85% deposits, 10% withdrawals, 5% disputes and resolves, over 65,535 clients. Release build on an Apple M4 Pro with 12 cores, 256 partitions and 12 workers, 5 runs each. Every run printed the same accounts.

| Run | Time | Peak memory |
|---|---|---|
| `sequential::run` | 2.6–2.9 s | about 300 MB |
| `concurrent::run`, one stream | 1.35–1.36 s | about 300 MB |
| `concurrent::run`, the same rows in four streams split by client | 0.36–0.39 s | about 300 MB |

- **With one stream, the reader is the limit.** Two workers are as fast as twelve.
- **The binary keeps `sequential::run`.** On small files, threads only add start-up time (2.0 ms against 1.5 ms on the spec's example). With `concurrent::run`, warnings would lose their line order, and an invalid header would stop its stream instead of failing the run (rule 11).
- **A map per client costs `sequential::run` time.** It made it about 25% slower (1.9 s to 2.6 s) and cut its memory by a quarter. It stays, because the client is the unit every rule applies to.

### A long-running server (not built)

`concurrent::run` returns once every stream has ended. A server would reuse its routers and workers:
- **Workers start once, and each connection gets a router.** Shutdown closes the channels and collects each worker's processors.
- **Readers become async tasks** for thousands of connections, and workers stay threads. The CSV reader is synchronous, so this needs an async line reader or a bridge to threads.
- **A live stream sends its partial batches before a read that could block,** so a quiet client's rows never wait for more traffic.
- **Partitions can move between workers:** stop routing to one, let its worker drain it, send its `TransactionProcessor` to the new worker, and resume. Each is saved as a snapshot plus a log of accepted commands.
- **Balances can be read while running,** with a job sent to every worker and answered in channel order.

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

- Warnings name the line, such as `line 4: rejected: insufficient available funds`, so stdout carries only the account CSV.
- Write failures are reported, never dropped: output and warnings are flushed before success is returned.
- The only errors ignored on purpose come after a fatal error: failing to print its message or the last warnings. There is nowhere left to report them, and the exit code already says the run failed.

## With more time

- **The long-running server** described under Scaling.
- **A disk-backed transaction map** (see Efficiency).
- **Quoted CSV fields** (rule 10). A fully quoted file fails at its header today.
- **A faster hasher,** such as FxHash or aHash. They give up the standard hasher's resistance to hash flooding, which a server reading outside input needs.
- **One channel per partition,** with each worker selecting among its partitions' channels, so a busy partition no longer delays its worker's others. It would be fairer but not faster, and it needs a dependency such as `crossbeam-channel` for `select`.
