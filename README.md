# Toy payments engine

Reads a CSV of transactions, applies them to client accounts, and prints the final account states as CSV.

## Usage

```sh
cargo run -- transactions.csv > accounts.csv
```

The input file is the only argument. Account states go to stdout; warnings and errors go to stderr.

## Assumptions

### Transactions

1. **Only deposits can be disputed.** A dispute holds funds the client received. A dispute on a withdrawal is ignored.
   *Rejected:* disputing withdrawals. Holding funds the client no longer has has no clear meaning.
2. **Disputes and chargebacks may make balances negative.** Example: deposit 10, withdraw 10, dispute the deposit. Available becomes -10, meaning the client owes that amount.
   *Rejected:* refusing a dispute when available funds are too low. It would let the deposit-withdraw-reverse fraud through.
3. **Withdrawals are checked against available funds, not total.** Held funds cannot be withdrawn.
4. **A dispute, resolve or chargeback must name the same client as the transaction it refers to.** Otherwise it is ignored, so one client's row can never move another client's funds.
5. **Each deposit goes through `Undisputed -> Disputed -> Resolved | ChargedBack`.** Resolved and ChargedBack are final, so a transaction cannot be disputed twice. A resolve or chargeback on a transaction that is not under dispute is ignored.
   *Rejected:* returning to `Undisputed` after a resolve. That allows endless dispute cycles on one deposit.
6. **A locked account rejects deposits and withdrawals.** Disputes, resolves and chargebacks on its earlier deposits are still processed. A freeze stops the client from moving money, not the bank from handling disputes.
   *Rejected:* ignoring every row after the chargeback.

### Transaction IDs

7. **Uniqueness is checked across all clients.** A deposit or withdrawal whose ID was already used by an accepted transaction, for any client, is rejected.
   *Rejected:* checking within each client only. That needs no shared state between workers, but it weakens the input's guarantee that IDs are unique across all clients. The shared state needed is small (see Design and Scaling).

### Rejected rows

8. **A rejected row changes nothing and leaves no trace.** It is reported on stderr. This covers insufficient funds, a locked account, a repeated ID, an unknown or mismatched transaction, an invalid dispute transition, arithmetic overflow, and malformed rows. A rejected row's ID is not reserved.
   *Rejected:* reserving the IDs of failed withdrawals. On valid input the output is the same either way, and it would add a "seen but never applied" state.
9. **Accounts are created only by accepted rows.** A client whose rows were all rejected does not appear in the output.
   *Rejected:* creating an account for any row that names a client, the literal reading of "if a client doesn't exist create a new record". That would contradict rule 8.
10. **Malformed rows are skipped, and processing continues.** Malformed means:
    - an unknown type, including one in a different case such as `Deposit`;
    - a deposit or withdrawal with a missing amount, or an amount of zero or less;
    - an amount with more than four decimal places (rejected, never rounded);
    - an amount on a dispute, resolve or chargeback (an empty amount column, as in the spec's examples, is not an amount);
    - a client that is not a `u16` or a tx that is not a `u32`;
    - fewer than three or more than four fields, or bytes that are not UTF-8.

    Quotes have no special meaning, because the format never quotes fields, so a stray quote spoils only its own row.

11. **Fatal errors stop the program with a non-zero exit code and nothing on stdout.** They are a missing or extra argument, an unreadable file, and a missing or invalid header. Output or a warning that cannot be written is fatal too; stdout may then hold part of the output.

### Ordering and concurrency

12. **Each client's rows are applied in the order they arrive.** The input only guarantees order within a single file. If the engine served many concurrent streams sharing one ledger, the order rows arrive in would be the truth. Real-time order across streams would have to be guaranteed upstream, for example by routing each client's rows through one stream.
    *Rejected:* treating each stream as its own ledger. A client's deposits and disputes may come from different sources.

### Output

13. **Amounts are printed with four decimal places.**
14. **Account rows come in no particular order.** The spec allows any order, so the writer prints accounts in the order it is given them.
    *Rejected:* sorting by client. Runs would be reproducible, but the spec doesn't ask for it.

## Design

- **Money is a fixed-point `i64` counting units of 0.0001.** Arithmetic is exact and checked for overflow. The maximum is about 9.2 × 10¹⁴.
  - `Amount` is the amount on a row. It is always greater than zero, checked once when the row is parsed.
  - `Balance` is an account balance. It is signed, because balances may go negative (rule 2).
  - *Rejected:* `rust_decimal`. It takes twice the memory and accepts any precision, so amounts with more than four decimals would still need rejecting by hand.
- **Rows are parsed once, at the edge,** into a `Command`: the client, the tx ID, and an `Action`: a deposit or a withdrawal with its amount, a dispute of an earlier deposit, or a `Settlement` of it (`Resolve` or `Chargeback`). Only deposits and withdrawals carry an amount, so a deposit without one, or a dispute with one, cannot be represented past the parser.
- **Whitespace is trimmed once, by the CSV reader** (`csv::Trim::All`), so `deposit, 1, 1, 1.0` parses. `Amount` itself rejects surrounding spaces, so trimming happens in exactly one place.
- **`Account` stores its client, `available`, `held`, `total` and `locked`.** Only `Account`'s own methods change balances, and each one keeps `total = available + held`. A property test checks that rule.
  - A deposit, dispute or settlement returns the new account together with the deposit's new state, so the ledger stores both or neither.
  - An account disputes and settles only deposits that carry its own client (rule 4).
- **`Ledger` is the only way to change state.** It holds every account and the transaction map below, and writes an account and its transaction together after every check, so a rejected command changes nothing (rule 8). Code outside the domain sees only an `AccountState`, a copy of an account's fields, so it can read balances but not change them.
- **One global map from tx ID to a stored transaction.**
  - A deposit entry keeps its client, amount and `DepositState` (`Undisputed`, `Disputed`, `Resolved` or `ChargedBack`).
  - A withdrawal entry keeps nothing else. It is stored only so its ID counts as used.
  - The same map serves the uniqueness check (rule 7) and the dispute lookup (rule 1).
- **The business rules stay free of I/O.** Only the CSV layer and `main` read or write, so the rules can be tested without files.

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

## Safety and Errors

The compiler and linter enforce the no-panic policy:
- `unsafe` code is forbidden.
- `unwrap`, `expect`, `panic!` and slice indexing are denied outside tests.
- Arithmetic that could overflow is denied unless it goes through checked operations.
