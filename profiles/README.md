# Bank profiles

How one bank lays out its CSV export is not part of europenny. The core knows the template every source is brought into and the report every import gives (`docs/MONEY.md`); a profile says how one bank's export maps onto that template. The profiles here are examples maintained by their contributors, not by the core: the core's own tests use invented banks only.

## Using one

A profile is used from the data folder, `<data>/_europenny/profiles/<name>.toml`. Install one from here:

```
europenny bank profile-install profiles/de-c24 --data <data> --dry-run
europenny bank profile-install profiles/de-c24 --data <data>
```

The profile is checked on its own sample first (no row may be refused) and stored under the name in its TOML. A different installed profile of that name is replaced only with `--replace`. A session can also write a profile for a bank that has none here (`statement_probe`, `profile_check`, `profile_write`).

## Contributing one

One folder per profile, named `<country>-<bank>` in lowercase, with three files and nothing else:

- `profile.toml`: the profile (format in `crates/europenny-bank/src/profile.rs` and the `statement_guide` tool). Bank-specific numbers go here as the documented optional parameters (`status_column` with `pending_values`, `redate_days`), never into the core. `currency` (or a currency column) and `decimal_separator` are required. A profile whose sample reads days 1 to 12 of one month written month first carries `date_order_confirmed = true` once the order was checked against the raw rows.
- `sample.csv` (or `sample.tsv`, ...): a small export in the bank's exact layout, header and encoding included, with **invented** names, IBANs, account numbers and amounts. Never a real export, not even with names changed.
- `expected.txt`: the output of `europenny bank profile-check sample.csv --profile profile.toml` on that sample, on an empty store (the dry run of `docs/MONEY.md` (d), then what the profile read). `EUROPENNY_PROFILES_WRITE=1 cargo test contributed_profiles` writes it; read it before committing.

The workspace test `contributed_profiles_read_their_samples` reads every folder here, knows none of them by name, and checks that each profile reads its sample with no row refused and gives exactly `expected.txt`. Update `expected.txt` in the same commit when the profile or the report changes.
