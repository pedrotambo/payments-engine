# Toy payments engine

Reads a CSV of transactions, applies them to client accounts, and prints the final account states as CSV.

## Usage

```sh
cargo run -- transactions.csv > accounts.csv
```

The input file is the only argument. Account states go to stdout; warnings and errors go to stderr. Building needs Rust 1.85 or newer (edition 2024); the tests need 1.88, for `proptest`.

## Design

```
                              ┌────────────────────────┐
                              │  main: opens the file  │
                              └────────────┬───────────┘
                                           ▼
┌────────────────┐            ┌────────────────────────┐            ┌────────────────┐
│                │            │         engine         │            │                │
│   io::input    │  Commands  │    sequential::run     │  accounts  │   io::output   │
│ CSV → Command  ├───────────→│    concurrent::run     ├───────────→│ accounts → CSV │
│                │            │  TransactionProcessor  │  warnings  │                │
│                │            │                        ├──────┐     │                │
└────────▲───────┘            └────────┬───────▲───────┘      │     └────────┬───────┘
         │                     Command ▼       │ Rejection    ▼              ▼
        CSV                   ┌────────┴───────┴───────┐   stderr         stdout
                              │         domain         │
                              │  ClientBook, Account,  │
                              │  Deposit: every rule   │
                              └────────────────────────┘
```

Dependencies point inward: `engine` uses `io` and `domain`, `io` builds `domain`'s `Command`s, and `domain` uses neither.

- **`domain` holds every business rule.** Accounts, deposits and their dispute lifecycle, and the checks of rules 1–9 live here, free of CSV, files and threads.
- **`io` is the CSV adapter.** It parses each row once, at the edge, into a `Command`, and writes the final accounts.
- **`engine` chooses the execution model** and connects `io` to `domain`: `sequential::run` or `concurrent::run`. Both hand each command to a `TransactionProcessor`, which keeps one `ClientBook` per client and passes the command to it. It holds no rules.

### Sequential: `sequential::run`

The binary's run, because it keeps warnings in line order and an invalid header fatal (rule 11). It streams the CSV one row at a time: each row is parsed into a `Command` and processed at once. All state is in memory, in hash maps: clients by ID, and each client's transactions by tx ID. Accounts are written when the input ends.

### Concurrent: `concurrent::run`

Reads many streams at once, as a server taking many TCP streams would. Clients are split into partitions, and partitions among workers. A property test splits the same rows across streams by client and checks that both runs write the same accounts.

```
stream 0 → reader + router ─┬→ channel → worker 0 → partitions 0, W, 2W, …
stream 1 → reader + router ─┼→ channel → worker 1 → partitions 1, W+1, …
   …                        └→ …
```

- **Clients map to fixed partitions, and partitions to workers.** A client's partition is `client_id % P`, and a partition's worker is `partition % W`. Each partition is one `TransactionProcessor`, touched only by its worker, so workers share no mutable state and take no locks. Global ID uniqueness is trusted (rule 7), so no worker needs another's IDs. `W` can change without remapping any client.
  *Not chosen:* one worker per partition (changing `W` would remap clients); one partition per client (65,536 processors, each with its own map).
- **Each stream has its own reader thread and router.** The router sends each command to its worker's bounded channel, in batches of 256 (one command per send made a stream 5× slower: every send woke a parked worker). A worker processes its channel in order, so a client's rows from one stream keep their order; across streams, rule 12 applies.
- **A failure stops as little as it can, and stdout gets all or nothing:**
  - a stream that cannot be read, or has an invalid header, stops alone with `stream S: stopped: …`, and the run succeeds;
  - a warning that cannot be written stops every stream, and the run returns the error;
  - a panic in any thread reaches the caller;
  - accounts are written only after every thread has finished.

  *Limit:* readers check for a failed run between rows, so a reader blocked in `read()` on an idle socket keeps the run open.
- **Warnings name their stream** (`stream 0, line 4: rejected: …`) and are not in line order: a reader reports a skipped row at once, and a worker reports a rejection when it processes that row's batch.

### Domain model

- **Money is a fixed-point `i64` counting units of 0.0001,** exact and checked for overflow, up to about 9.2 × 10¹⁴. `Amount` (on a row, always positive) and `Balance` (on an account, signed because of rule 2) are separate types.
  *Not chosen:* `rust_decimal`. It takes twice the memory and accepts any precision, so over-precise amounts would still need rejecting by hand.
- **A `ClientBook` holds one client's account and transactions, and is the only way to change them.** No rule reaches past one client (rule 7), so the client is the unit of consistency. The book writes the account and the transaction together, after every check.
- **Each client's transactions are one map by tx ID.** A deposit keeps its amount and `DepositState`; a withdrawal keeps nothing and is stored only so its ID counts as used. The same map serves the ID check (rule 7) and the dispute lookup (rules 1 and 4).

### Dependencies

- **`csv`** reads the input: it trims whitespace, accepts three or four fields per row, a byte-order mark and Windows line endings, and gives line numbers for warnings. Output doesn't use it, because no value ever needs quoting.
- **`thiserror`** derives `Display` and `Error` for the error types at compile time.
- **`proptest`** is used only by tests.

## Assumptions

### Transactions

1. **Only deposits can be disputed.** A dispute holds funds the client received; one on a withdrawal is rejected.
   *Not chosen:* disputing withdrawals. Holding funds that have already left the account has no clear meaning.
2. **Disputes and chargebacks may make balances negative.** Deposit 10, withdraw 10, dispute the deposit: available becomes -10, which the client owes.
   *Not chosen:* refusing a dispute when available funds are too low. It would let the deposit-withdraw-reverse fraud through.
3. **Withdrawals are checked against available funds, not total.** Held funds cannot be withdrawn.
4. **A dispute, resolve or chargeback refers to a transaction of its own client.** Transactions are looked up by client and ID, so a row naming another client's transaction finds nothing and is rejected.
5. **Each deposit goes through `Undisputed -> Disputed -> Resolved | ChargedBack`.** Resolved and ChargedBack are final, so a deposit cannot be disputed twice. A resolve or chargeback on a deposit that is not under dispute is rejected.
   *Not chosen:* returning to `Undisputed` after a resolve. That allows endless dispute cycles.
6. **A locked account rejects deposits and withdrawals,** but still processes disputes, resolves and chargebacks on its earlier deposits. A freeze stops the client from moving money, not the bank from handling disputes.
   *Not chosen:* ignoring every row after the chargeback.

### Transaction IDs

7. **IDs are checked within each client; uniqueness across clients is trusted.** The spec guarantees globally unique IDs, so whatever produces the input must ensure it. Within a client, a deposit or withdrawal reusing the ID of an accepted transaction is rejected, which catches a replayed row. If the guarantee breaks anyway, each client's disputes still reach only its own transactions (rule 4).
   *Not chosen:* checking across all clients. It re-checks a guarantee, and once clients are split across workers it needs a set shared by all of them, with each ID claimed before its command and released if the command is rejected.

### Rejected, skipped and fatal

8. **A rejected row changes no balance and records no transaction,** and it prints a warning on stderr. It can still create its client's empty account (rule 9). Rows are rejected for insufficient funds, a locked account, a repeated ID, an unknown transaction, an invalid dispute step or an overflow; a skipped row (rule 10) changes nothing either. A rejected row's ID stays free.
   *Not chosen:* reserving the IDs of failed withdrawals. Valid input gives the same output either way, and it adds a "seen but never applied" state.
9. **Every parsed row creates its client's account, even a rejected row.** The spec says "if a client doesn't exist create a new record" without conditions, so a client whose rows were all rejected is listed with zero balances. A skipped row (rule 10) creates nothing, because it never became a command.
   *Not chosen:* creating accounts only from accepted rows, so a rejected row would leave no trace. That drops a record the spec says to create.
10. **Malformed rows are skipped, and processing continues.** Malformed means:
    - an unknown type, including one in a different case such as `Deposit`;
    - a deposit or withdrawal with a missing amount, or an amount of zero or less;
    - an amount with more than four decimal places, even trailing zeros such as `1.00000` (skipped, never rounded);
    - an amount that is not digits with an optional point between digits, such as `.5`, `5.`, `+1` or `1e5`;
    - an amount on a dispute, resolve or chargeback (an empty amount column, as in the spec's examples, is not an amount);
    - a client that is not a `u16` or a tx that is not a `u32`;
    - fewer than three or more than four fields, or bytes that are not UTF-8.

    Quotes have no special meaning, because the format never quotes fields, so a stray quote spoils only its own row.

11. **Fatal errors exit non-zero with nothing on stdout:** a missing or extra argument, an unreadable file, a missing or invalid header. Output or a warning that cannot be written is fatal too; stdout may then hold part of the output.

### Ordering

12. **Each client's rows are processed in the order they arrive.** With many streams, arrival order is the truth; real-time order across streams has to be guaranteed upstream, for example by sending each client's rows through one stream.
    *Not chosen:* treating each stream as its own bank. A client's deposits and disputes may come from different sources.

### Output

13. **Amounts are printed with four decimal places.**
14. **Accounts come in no particular order,** as the spec allows: the writer prints them in the order it is given them.
    *Not chosen:* sorting by client. Runs would be reproducible, but the spec doesn't ask for it.

## Correctness

### Invalid states cannot be represented

- **An `Amount` is above zero with at most four decimals.** Only its parser creates one.
- **A balance changes only by adding or subtracting an `Amount` through checked arithmetic,** so it cannot overflow silently.
- **`ClientId` and `TxId` are distinct types,** so one cannot be passed for the other.
- **A command's shape matches its kind.** Only deposits and withdrawals carry an amount, so a dispute with one, or a deposit without one, cannot exist past the parser.
- **A deposit's state is private.** Only its own `dispute`, `resolve` and `chargeback` move it, and they refuse any step outside rule 5.
- **Only `Account`'s methods change balances,** and each keeps `total = available + held`. A deposit, dispute, resolve or chargeback returns the new account with the deposit's new state, so the book stores both or neither.
- **Every command reaches an account.** The processor opens the client's `ClientBook` before handing it the command, so a client is listed even if all its rows were rejected (rule 9).
- **Code outside the domain reads an `AccountSnapshot`,** a copy it cannot use to change balances. The crate exports only `run` (the sequential run), the `concurrent` module (its `run` and `Partitioning`) and `RunError`.

### Tests

- **Each rule has unit tests in the module that owns it.** `ClientBook` tests check the balances after every rejection.
- **Property tests** run random command sequences, weighted so locked accounts, resolves, chargebacks and overflows actually happen. After every command, `total = available + held`; removing any rejected command changes no other result and no final balance (rule 8); every client a command names has exactly one account (rule 9). Others check that balances print with four decimals and parse back, and that subtracting an added amount restores a balance.
- **Sample data runs through the real binary.** `tests/cli.rs` runs the built binary on each folder in `tests/fixtures/` (an input, its expected accounts and its expected warnings), as the grader does. The first case is the spec's example.
- **Built test-first.** Each test was written before its code and seen failing for the expected reason; bugs planted one at a time then confirmed it catches them.

## Efficiency

| State | Worst case | Size |
|---|---|---|
| Accounts | 65,536 clients | about 2 MB |
| Stored transactions | 4.3 billion IDs | 100+ GB |

The limit is the stored transactions: every deposit is kept, because any earlier deposit can be disputed. For the worst case, the transaction map would move to disk, in an embedded key-value store. That change stays inside the storage layer and leaves the rules untouched.

*Not chosen:* a dispute window, which forgets old deposits (it changes a rule the input does not state); two passes that store only disputed deposits (a stream cannot be read twice).

## Scaling

A long-running server is not built: `concurrent::run` returns once every stream has ended. A server would keep its workers running:
- **Workers start once, and each new connection gets a router** over their channels.
- **Readers become async tasks,** because a thread per connection doesn't reach thousands. The CSV reader is synchronous, so this needs an async line reader or a bridge to threads.
- **A live stream sends its partial batches before a read that could block,** so a quiet client's rows don't wait for more traffic.
- **A partition is the unit to move and to save.** To move one, stop routing to it, let its worker drain it, and hand its `TransactionProcessor` to the new worker. To save one, write a snapshot plus a log of accepted commands.

## Safety and Errors

The compiler and linter enforce the no-panic policy: `unsafe` code is forbidden; `unwrap`, `expect`, `panic!` and slice indexing are denied outside tests; and arithmetic that could overflow is denied unless it goes through checked operations.

Every problem is one of three kinds, each with its own error type:

| Kind | Example | Result |
|---|---|---|
| Malformed row (rule 10) | unknown type, bad amount | skipped; `line N: skipped: …` on stderr; processing continues |
| Rejected row (rule 8) | insufficient funds, locked account | state unchanged; `line N: rejected: …` on stderr; processing continues |
| Fatal (rule 11) | invalid header, unreadable file, failed write | non-zero exit; one message on stderr |

- **Write failures are never dropped:** output and warnings are flushed before success is returned.
- **The only errors ignored on purpose come after the run has already failed:** printing the fatal message, and a reader sending its last batch or its `stopped` warning. Nowhere is left to report them, and the exit code or returned error already says the run failed.

## With more time

- **The long-running server** described under Scaling.
- **A disk-backed transaction map** (see Efficiency).
- **Quoted CSV fields** (rule 10). A fully quoted file fails at its header today.
- **A faster hasher,** such as FxHash or aHash. They give up the standard hasher's resistance to hash flooding, which a server reading outside input needs.
- **One channel per partition,** with each worker selecting among its partitions' channels, so a busy partition no longer delays its worker's others. It would be fairer but not faster, and it needs a dependency such as `crossbeam-channel` for `select`.
