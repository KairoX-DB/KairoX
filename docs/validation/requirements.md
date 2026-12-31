# KairoX requirements for validation

Each requirement has a stable ID and the automated tests that verify it
(Rust test function names, in backticks). `scripts/validation/trace.py`
reads this table, finds the tests in the source tree and, with test
output, their results; it writes [traceability.md](traceability.md).

Rules:

- IDs never change meaning and are never reused. Retire a requirement by
  marking it *(retired)* in the text.
- Every requirement names at least one test. A requirement verified by hand
  names the IQ or OQ script step instead (`iq:<step>`, `oq:<step>`), see
  [iq.sh](../../scripts/validation/iq.sh) and [oq.py](../../scripts/validation/oq.py).
- A test name may appear under several requirements.

Risk (for the user's own risk assessment, GAMP 5 style): **H** high impact
on data integrity or security, **M** medium, **L** low.

## Data ingest and storage

| ID | Requirement | Risk | Tests |
|---|---|---|---|
| KX-ING-01 | Accept the KairosDB `POST /api/v1/datapoints` JSON (array or object, `datapoints` and `timestamp`/`value` forms) and store every point | H | `write_and_raw_query`, `booleans_text_and_type`, `points_reach_storage` |
| KX-ING-02 | Refuse invalid input with KairosDB-style messages, store nothing from a refused batch | H | `group_by_tag_and_errors`, `rejects_nan_strings_and_oversized_names`, `invalid_batches_are_rejected_not_retried` |
| KX-ING-03 | Keep a data quality and an optional server timestamp per value | M | `quality_per_value`, `server_timestamps`, `data_quality_per_value`, `source_and_server_timestamps` |
| KX-ING-04 | Acknowledge a write only after it is durable in the write-ahead log (fsync by default) | H | `append_read_roll_and_reopen`, `concurrent_appends_group_commit`, `data_survives_restart` |
| KX-ING-05 | When the database is down, keep writes in the WAL and replay them in order; answer 503 when the WAL budget is full | H | `buffers_while_backend_is_down_then_replays`, `replays_after_restart`, `full_wal_returns_unavailable`, `disk_budget_backpressure`, `recovers_from_a_full_disk` |
| KX-ING-06 | Survive a damaged or torn WAL tail without losing earlier records | H | `torn_tail_is_cut`, `wal_segments_survive_damage`, `wal_codec_takes_mutated_records` |
| KX-ING-07 | Store and read back through Cassandra 5 in the KairosDB-compatible layout | H | `rest_wal_cassandra_round_trip`, `cassandra_conformance`, `kairosdb_keyspace_reads_back_what_kairox_stored`, `row_keys_round_trip_and_match_kairosdb` |
| KX-ING-08 | Compression rules (deadband, swinging door) stay within their error bound and keep the newest value | M | `deadband_error_bound`, `swinging_door_error_bound`, `swinging_door_holds_the_newest_value`, `compression_rules_apply_at_ingest` |
| KX-ING-09 | Gateways and connectors write over gRPC with API keys and retry only when the server is unavailable | M | `points_reach_storage`, `api_keys_are_required_in_authenticated_mode`, `unavailable_storage_means_retry`, `grpc_over_tls` |
| KX-ING-10 | The optional Kafka tier loses no acknowledged write | H | `produce_then_consume_keeps_everything`, `offset_moves_only_after_the_store_accepts`, `consumer_resumes_from_committed_offset` |
| KX-ING-11 | Points the database confirmed and then lost in a crash are written again; a restart does not bring deleted points back | H | `confirmed_points_lost_in_a_crash_are_written_again`, `confirmed_records_leave_the_log_after_the_hold`, `a_restart_does_not_bring_deleted_points_back` |
| KX-ING-12 | When a value is sent again, such as a correction, the newest one is kept, also when writes to the database are retried | H | `newest_value_wins_one_chunk_at_a_time`, `newest_value_wins_with_several_chunks_at_once` |
| KX-ING-13 | Values can be numbers, text, true/false or arrays of numbers, and keep their type through the write-ahead log, corrections, gRPC, export and import | M | `arrays`, `arrays_and_corrections`, `arrays_and_type_locks`, `every_data_type_survives_export_and_import` |
| KX-ING-14 | A new metric can be locked to one type: other types are refused with a message, the good values are saved, on every server of a cluster | H | `a_locked_metric_refuses_other_types_and_keeps_the_good_values`, `refuses_other_types_and_keeps_the_rest`, `each_type_can_be_locked`, `only_new_metrics_can_be_locked`, `a_lock_applies_on_every_server_at_once`, `finds_locks_made_elsewhere` |

## Queries and aggregation

| ID | Requirement | Risk | Tests |
|---|---|---|---|
| KX-QRY-01 | Answer `POST /api/v1/datapoints/query` like KairosDB 1.3 (golden cases recorded from KairosDB) | H | `golden_cases_match_kairosdb`, `golden_cases_match_kairosdb_on_cassandra_split_and_not` |
| KX-QRY-02 | Range aggregators bucket like KairosDB: `align_sampling`, `align_start_time`, `align_end_time`, calendar months and years, time zones and DST | H | `golden_cases_match_kairosdb`, `calendar_month_buckets_with_time_zone`, `days_follow_dst_in_time_zone`, `month_buckets_are_calendar_months`, `weeks_start_monday_and_years`, `align_options` |
| KX-QRY-03 | Every KairosDB aggregator and grouper is available and documented | M | `aggregators`, `aggregator_chain_and_new_aggregators`, `range_kinds`, `point_aggregators`, `every_aggregator_and_grouper_is_described` |
| KX-QRY-04 | Group by tag, time, value and bin as KairosDB does | M | `group_by_tag_and_errors`, `time_groups_count_from_the_query_start`, `value_groups_truncate_toward_zero`, `bins_count_the_bins_at_or_below` |
| KX-QRY-05 | Historian aggregates (time-weighted average, interpolation, value at time, duration in state) | M | `historian_aggregates`, `twa_weights_by_time`, `interpolate_and_at_time`, `duration_in_state_holds_values_until_the_next_point` |
| KX-QRY-06 | Heavy queries cannot starve writes; running queries can be listed and cancelled | M | `query_slots_protect_writes`, `running_queries_can_be_listed_and_killed` |
| KX-QRY-07 | Any query input gives an answer or a 4xx error, never a crash or 5xx | H | `query_api_never_fails_on_bad_input`, `found_by_fuzzing` |
| KX-QRY-08 | Results are the same with split reads on and off, on the memory and Cassandra backends | H | `golden_cases_match_kairosdb_on_cassandra_split_and_not`, `read_pieces_cover_the_range_once_in_order` |
| KX-QRY-09 | A metric with values of several types gives one result per type; arrays are returned as sent and take part in no calculation | H | `one_result_per_type`, `one_type_is_answered_as_before`, `arrays_take_part_in_no_aggregator`, `a_state_ends_at_the_next_value_of_any_type` |
| KX-QRY-10 | Aggregation per series and then across series, when a query asks for it; other queries are answered as before | M | `combines_the_value_of_each_series`, `without_it_the_readings_are_pooled_as_before`, `combines_inside_each_group` |

## Data changes

| ID | Requirement | Risk | Tests |
|---|---|---|---|
| KX-CHG-01 | Corrections keep every original value with who, when and why | H | `corrections_keep_originals`, `keeps_every_original`, `same_timestamp_twice_in_one_request` |
| KX-CHG-02 | Deleting points or metrics removes exactly what was asked | H | `delete_points_and_metric`, `delete_waits_for_buffered_writes`, `survives_reopen_including_deletes` |
| KX-CHG-03 | Roll-ups rewrite the open bucket and then move on | M | `rewrites_the_open_bucket_then_moves_on`, `rollups_api` |
| KX-CHG-04 | Export and import (CSV, JSON lines, Parquet, KairosDB) round-trip the data | M | `export_import_csv_plain`, `export_import_jsonl_zstd`, `export_import_parquet`, `import_from_kairosdb`, `export_download_and_import` |
| KX-CHG-05 | With the switch on, roll-ups follow late, corrected and deleted readings and equal a fresh calculation | H | `rollups_recalculate_late_values`, `equals_a_fresh_calculation`, `notes_only_periods_that_are_over`, `notes_deletes`, `notes_lost_in_a_database_crash_are_written_again` |
| KX-CHG-06 | A metric that was deleted and is used again is found on every server, without its old readings | H | `deleted_on_one_server_written_through_the_other`, `deletes_during_writes`, `which_metrics_were_deleted_since` |

## Events and alarms (optional add-on)

These rows cover KairoX's side. That the add-on itself keeps every event it
confirmed exactly once is tested in
[Kairox-Events](https://github.com/KairoX-DB/Kairox-Events) (`cargo test`,
`scripts/kill-test.py`, `scripts/confirmed-loss-test.py`), with its own results.

| ID | Requirement | Risk | Tests |
|---|---|---|---|
| KX-EVT-01 | A user or key writes and reads events and alarms only in the streams its access rules allow | H | `writing_needs_every_stream`, `reading_shows_only_allowed_streams`, `alarms_follow_the_rules_of_their_stream` |
| KX-EVT-02 | Only administrators install, change or remove the add-on and its retention | H | `only_administrators_change_the_addon` |
| KX-EVT-03 | Without the add-on, writes are refused with 503, so that senders keep their events | H | `says_when_the_addon_is_missing` |
| KX-EVT-04 | Events that wait for the database are copied to another server of the cluster | M | `waiting_events_get_a_copy_on_another_server` |
| KX-EVT-05 | Each event is also a reading, once, and connectors can send events over gRPC | M | `each_event_is_a_point_too`, `events_over_grpc` |

## Security

| ID | Requirement | Risk | Tests |
|---|---|---|---|
| KX-SEC-01 | Access modes: passwordless keeps data open but admin closed; mixed protects named metrics; authenticated needs a credential for everything except health and version | H | `passwordless_mode_keeps_data_open_but_admin_closed`, `mixed_mode_protects_named_metrics_only`, `authenticated_mode`, `route_needs` |
| KX-SEC-02 | The admin account always has a password; first start needs the setup token | H | `setup_login_and_password_change`, `authenticated_mode` |
| KX-SEC-03 | Users, groups and per-metric access rules decide what each person and key may read and write | H | `users_groups_and_rules_in_authenticated_mode`, `users_sign_in_and_follow_rules`, `api_key_limited_to_metric_patterns`, `key_limited_to_patterns`, `permissions` |
| KX-SEC-04 | Passwords hashed with Argon2id, API keys stored as hashes, records survive restarts | H | `records_survive_reopen`, `api_keys_and_modes` |
| KX-SEC-05 | Password policy: a minimum length set on the Settings page | M | `password_length_and_idle_sessions` |
| KX-SEC-06 | Sessions end after the longest sign-in time, after idle time, and when the user is disabled or changes password | H | `password_length_and_idle_sessions`, `disable_delete_and_password`, `cookies` |
| KX-SEC-07 | TLS for HTTP, gRPC, the cluster port and Cassandra | H | `https`, `grpc_over_tls`, `mutual_tls`, `tls_connection`, `tls_sections_parse` |
| KX-SEC-08 | Cluster nodes refuse peers without the cluster secret | H | `wrong_secret_is_refused` |
| KX-SEC-09 | The admin endpoints can be moved off the data port | M | `data_listener_without_admin_endpoints` |
| KX-SEC-10 | Ingest and WAL parsers never crash on untrusted bytes | H | `ingest_parser_takes_any_json`, `ingest_api_never_fails_on_bad_input`, `ingest_api_takes_any_bytes`, `wal_codec_takes_any_bytes`, `rejects_garbage` |
| KX-SEC-11 | Configuration backups are encrypted with a passphrase; a wrong passphrase or damage is detected | H | `config_backup_and_restore`, `wrong_passphrase_and_damage`, `round_trip_sizes` |
| KX-SEC-12 | Secrets are masked in the Settings page and API | M | `secrets_are_masked`, `options_mask_and_keep_secrets` |
| KX-SEC-13 | A configurable system use notice is shown before sign-in and returned to API clients; when required, sign-in needs its acceptance, which is audited (IEC 62443-4-2 CR 1.12) | M | `sign_in_notice`, `paragraphs_keep_line_breaks` |
| KX-SEC-14 | API keys may expire; an expired key is refused with a clear message and the refusal audited; a longest key life can be required (CR 1.5) | H | `api_keys_expire`, `api_keys_expire_and_respect_the_longest_life` |
| KX-SEC-15 | An account is locked after repeated failed sign-ins or signatures, cluster-wide; locks and unlocks are audited; administrators unlock; the built-in admin can always recover on the server itself (CR 1.11) | H | `accounts_lock_after_failed_sign_ins_and_admins_unlock_them`, `failed_signatures_count_towards_the_lockout`, `locks_after_failures_and_unlocks`, `unknown_names_and_the_builtin_admin`, `security_records` |
| KX-SEC-16 | The web UI is served with a Content-Security-Policy without inline scripts and other browser security headers; changes sent with the session cookie from another site are refused and audited (CR 3.1, CR 2.1) | H | `browser_security_headers`, `changes_with_the_session_cookie_must_come_from_this_server`, `origin_check`, `oq:headers` |
| KX-SEC-17 | A connector can ask for access; only an administrator sees, accepts or declines the request, and the key is limited to what was asked for | H | `ask_accept_collect_write`, `refusals`, `events_are_asked_for_and_shown`, `open_server_needs_no_request` |

## Audit trail and electronic signatures (21 CFR Part 11, EU GMP Annex 11)

| ID | Requirement | Risk | Tests |
|---|---|---|---|
| KX-AUD-01 | Every change, sign-in and refused request is in the audit log with actor, time, source and outcome | H | `audit_actions`, `failed_logins_are_audited`, `file_store_appends_rotates_and_filters`, `memory_store_keeps_newest` |
| KX-AUD-02 | The audit log has no API to change or delete events; it is kept for the retention period | H | `audit_actions`, `oq:audit-immutable` |
| KX-AUD-03 | Electronic signatures can be required per kind of action (corrections, deletes, settings, accounts, restores) | H | `corrections_need_a_signature`, `deletes_need_a_signature`, `setting_changes_need_a_signature`, `user_and_access_changes_need_a_signature`, `restores_need_a_signature`, `actions` |
| KX-AUD-04 | A signature needs the signer's password again, a meaning and a reason; API keys cannot sign; failures are audited | H | `sign_checks_password_meaning_and_reason`, `corrections_need_a_signature` |
| KX-AUD-05 | The signature (user, full name, time, meaning, reason, hash of the change) is stored with the audit event and the correction, and its seal shows any alteration | H | `corrections_need_a_signature`, `sign_checks_password_meaning_and_reason`, `cassandra_audit_signatures_on_an_older_table`, `signing_when_not_required_is_recorded` |
| KX-AUD-06 | With `security.audit_required` on, every audited change is recorded before it runs and refused (503, nothing changed) while the audit log cannot be written; the result replaces the pending record (CR 2.10) | H | `changes_are_refused_while_the_audit_log_cannot_record_them`, `pending_events_are_replaced_by_their_result`, `cassandra_audit_signatures_on_an_older_table` |

## Operations

| ID | Requirement | Risk | Tests |
|---|---|---|---|
| KX-OPS-01 | Every setting is on the Settings page, validated all-or-nothing, live settings apply without restart | M | `settings_api`, `validation_is_all_or_nothing`, `live_settings_apply`, `registry_matches_config`, `example_keys_are_registered` |
| KX-OPS-02 | Health, version and Prometheus metrics are available to monitoring | M | `metricnames_version_health`, `prometheus_metrics_and_clock_drift` |
| KX-OPS-03 | In-app alerts fire, can be acknowledged and resolve | M | `alerts_fire_acknowledge_and_resolve`, `fires_after_for_and_resolves`, `node_down_and_storage_down` |
| KX-OPS-04 | A cluster routes writes to the owning node and fails over | H | `writes_reach_the_owner`, `members_routing_and_failover`, `unreachable_owner_falls_back`, `leader_election` |
| KX-OPS-05 | The documented API (OpenAPI) matches the server | L | `spec_is_served_and_committed_copy_is_current`, `documented_examples_are_accepted` |
| KX-OPS-06 | An installed server runs the released version with the expected configuration (IQ) | M | `iq:version`, `iq:config`, `example_config_parses` |
