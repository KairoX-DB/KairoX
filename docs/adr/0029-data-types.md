# 0029. Data types: a type on every value, arrays, and a lock per metric

- Status: Accepted
- Date: 2026-12-31
- Extends: 0003 (values), issues #101 and #112

## Context

A metric had no data type. 10, "ERROR" and 11 were all stored, a query returned
them mixed in one result, and nobody could ask KairoX to refuse a wrong type.
Arrays were refused. Three designs, and mixes of them, were tried on the same
124 scenarios: the first value fixes the type; a locked type for every metric,
number by default; a type tag on every value.

- Fixing or locking the type everywhere loses values of senders that cannot repeat
  them (a PLC tag that turned to text lost 30 of 30 texts).
- A type tag that splits the series loses nothing, but a correction with another
  type leaves both values: the wrong 999 stays in the average.

## Decision

- **The tag is the kind byte every stored value already starts with.** Arrays get
  a new kind, 4. No table changes and no migration, one value per series and time,
  and corrections of any type replace the old value. API answers do not show the
  tag; the `type` entry of `group_by` stays `number`.
- **Results are split by type when read.** Calculations use only numbers. Raw
  values, `count`, `first`, `last`, `gaps` and `trim` give one result per type,
  numbers first. `at_time` and `duration_in_state` look at all types but arrays
  together, as a state ends with the next value of any type. A metric with one
  type is answered as before.
- **Arrays** hold 1 to 65,536 finite numbers, whole or decimal, in the narrowest
  element that loses nothing. No aggregator takes them.
- **A lock per metric, off by default.** Refused values are named in a `400`; the
  rest of the request is saved. There is no warning for mixed types without a lock:
  nobody could act on it.
- **Only metrics without data can be locked.** The order is: look for data, store
  the lock, have every live server confirm it, look for data again. A write
  accepted before the last server confirmed is found by the second look, and the
  lock is taken back.
- **Locks live in the metadata table** (service `_type_locks`), in the memory of
  every server and in `type-locks.json` in its data folder. A server asks the table
  once about each metric it has not seen. If Cassandra does not answer, the values
  are accepted: losing them is worse than a wrong type.
- **The write-ahead log uses its new record version only for records with arrays**,
  so servers of the older version can still take over the others' logs during an
  update.

## Consequences

- Servers of the older version leave arrays out of their answers, and a lock cannot
  be set until every server is updated.
- A query that mixed types in one result now gives several results.
- Roll-ups and `save_as` keep the first result only, so of a metric with numbers and
  text, the numbers.
- A lock that is taken back may have refused a value in the meantime.
- If data waits longer than 3 seconds in another server's log because Cassandra is
  slow, a metric can be locked although values of another type are on their way.
  They stay readable as a result of their own.
- Not checked: results of roll-ups and `save_as`, and Kafka topics that other
  programs write to.
- Locking metrics that already hold data comes later: it needs a scan of what is
  stored, and a decision about values of other types.
