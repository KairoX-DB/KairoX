//! OpenAPI 3.1 description of the REST API, served at
//! `GET /api/v1/openapi.json` and committed as `docs/openapi.json` (the web
//! UI generates its TypeScript types from that file).
//!
//! The KairosDB request formats are loose (numbers or strings, one value or
//! a list), so the schemas here are written for clients rather than derived
//! from the parser types. `tests/api/openapi.rs` checks that the committed
//! file is current and that the documented examples are accepted.

#![allow(dead_code)] // the types and functions below exist only to be described

use serde::{Deserialize, Serialize};
use serde_json::Value as J;
use utoipa::{OpenApi, ToSchema};

#[derive(OpenApi)]
#[openapi(
    info(
        title = "KairoX REST API",
        description = "KairosDB 1.3 compatible time-series API, with KairoX extensions (data quality, security).",
        license(name = "Apache-2.0", identifier = "Apache-2.0")
    ),
    paths(
        write, query, query_tags, delete_points, delete_metric, metric_names, tag_names, tag_values, version,
        meta_service_keys, meta_keys, meta_get, meta_put, meta_delete, features, feature,
        health_check, health_status, stats, crate::cluster::get, crate::cluster::storage, crate::join::start, crate::join::start_address_get, crate::join::issue_key, crate::join::get_key, crate::join::find, crate::join::add, crate::join::about, crate::join::join_request, crate::join::nearby, crate::join::join, crate::join::joining, crate::join::wait, crate::join::stop_waiting, crate::join::hello, crate::join::accept, crate::join::remove_member, crate::join::change_role, crate::connect::about, crate::connect::ask, crate::connect::collect, crate::connect::list, crate::connect::accept, crate::connect::decline, crate::storage_join::control, crate::storage_join::set_copies, metrics, auth_status, auth_setup, auth_login, auth_logout, auth_password,
        list_keys, create_key, update_key, revoke_key, list_lockouts, unlock_account, list_jobs, submit_job, import_job, upload_snapshot, get_job, cancel_job, delete_job,
        job_file, test_job_storage, list_schedules, create_schedule, update_schedule, delete_schedule, run_schedule, config_restore,
        list_rollups, create_rollup, get_rollup, update_rollup, delete_rollup, rollup_status, run_rollup,
        list_queries, kill_query, correct, correction_history, create_annotation, query_annotations,
        delete_annotation, save_events, query_events, count_events, event_streams, set_event_stream,
        save_alarms, active_alarms, query_alarms, alarm_history,
        crate::events::addon_get, crate::events::addon_install, crate::events::addon_remove, list_users, create_user, get_user, update_user, delete_user, list_groups,
        create_group, update_group, delete_group, list_rules, create_rule, delete_rule, check_access, audit_log,
        get_certauth, update_certauth, create_cert_mapping, delete_cert_mapping, inspect_certificate,
        list_limits, set_limits,
        get_settings, update_settings, reset_settings, settings_action, asset_levels, list_assets, create_asset,
        get_asset, update_asset, delete_asset, asset_values, compression_rules, put_compression_rule,
        delete_compression_rule, compression_stats, compression_preview, type_locks, put_type_lock, delete_type_lock, list_alerts, acknowledge_alert,
        get_alert_rules, put_alert_rules, reset_alert_rules
    ),
    components(schemas(
        Metric, DataPoint, Quality, QueryRequest, MetricQuery, RelativeTime, TimeUnit, GroupBy, Aggregator, AcrossSeries,
        AcrossAggregator, AcrossSeriesResult,
        QueryResponse, MetricResult, SeriesResult, Errors, Results, Version, AuthStatus, AccessMode, Principal,
        ScoreThreshold, Permission, KeyRule, ApiKey, NewKey, KeyUpdate, UpdatedKey, CreatedKey, KeyList, Lockout, LockoutList, Setup, Login, PasswordChange, NewJob, ExportFormat,
        ExportCompression, ImportFormat, RestoreMode, JobStatus, JobProgress, JobFile, Job, JobList, StorageTest, RestoreRequest, RestoreReport,
        ScheduledJob, NewSchedule, Schedule, ScheduleList, RollupTask, Rollup, RollupCreated, RollupStatus,
        RollupRunStatus, RollupRecalculated, Correction, Corrected, CorrectionQuery, CorrectionHistory, NewAnnotation, Annotation,
        AnnotationQuery, AnnotationList, Event, SavedEvent, SaveEvents, EventsSaved, EventFilter, EventOrder, EventQuery, EventPage,
        EventGroup, EventCountQuery, EventBucket, EventCount, EventStream, EventStreams, EventRetention,
        AlarmStep, AlarmAction, AlarmState, SaveAlarms, OpenAlarmFilter, OpenAlarmQuery, OpenAlarm, OpenAlarms,
        SavedAlarmStep, AlarmPage, AlarmHistoryQuery, AlarmOccurrence, AlarmHistory,
        crate::events::Addon, crate::events::AddonStatus, crate::events::AddonContainer, crate::events::AddonInstall, crate::events::AddonChange, User, NewUser, UserUpdate, UserList, Group, NewGroup, GroupUpdate, GroupList, Subject,
        AclRule, NewRule, RuleList, CheckSubject, AccessCheck, AccessCheckResult, AuditOutcome, AuditEvent, AuditList,
        CertMode, CertField, CertTarget, CertInfo, CertMapping, NewCertMapping, CertAuthView, CertAuthUpdate,
        CertInspect, CertInspectResult, LimitTargetKind, LimitTarget, LimitValues, LimitRecord, LimitList,
        SettingSection, SettingAction, SettingChoice, SettingType, SettingSource, SettingEntry, SettingsView, SettingsChange, SettingsReset,
        SettingsErrors, crate::cluster::ClusterView, crate::cluster::StorageView, crate::cluster::Advice, kairox_storage::StorageTopology, kairox_storage::StorageNode, kairox_storage::KeyspaceReplication, crate::cluster::ClusterCounters, kairox_cluster::Member, crate::join::JoinKey, crate::join::Candidate, crate::join::FindBody, crate::join::FindResult, crate::join::AddBody, crate::join::AddResult, crate::join::WaitBody, crate::join::ClusterAbout, crate::join::NearbyServer, crate::join::NearbyCluster, crate::join::NearbyResult, crate::join::JoinBody, crate::join::JoinRequest, crate::join::JoiningView, crate::join::HelloBody, crate::join::StartResult, crate::join::StartAddress, crate::join::StartBody, crate::join::RoleBody, crate::join::MemberChange, crate::connect::ServerAbout, crate::connect::AccessRequestBody, crate::connect::AccessRequested, crate::connect::CollectBody, crate::connect::Collection, crate::connect::WaitingConnector, crate::connect::WaitingConnectors, crate::storage_join::StorageControl, crate::storage_join::CopiesBody, crate::storage_join::CopiesResult,
        kairox_cluster::NodeStats, kairox_cluster::NodeRole,
        AssetLevel, AssetLevelList, Binding, AssetInput, Asset, AssetList, AssetChild, AssetDetail,
        AssetDeleted, LatestValue, AssetValue, AssetValues, CompressionMode, CompressionRule, CompressionRules,
        CompressionMetricStats, CompressionStats, CompressionPreview, CompressionSample, CompressionPreviewResult,
        DataType, TypeLock, TypeLocks,
        crate::alerts::Alert, crate::alerts::AlertEvent, crate::alerts::AlertState, crate::alerts::AlertRule,
        crate::alerts::Reading, crate::alerts::Severity, crate::alerts::Acknowledge, crate::alerts::RulesChange,
        AlertList, AlertRules, SignatureBlock, Signature, SecurityPolicy
    )),
    modifiers(&Security),
    tags(
        (name = "data", description = "Writing, querying and deleting data points"),
        (name = "events", description = "Events, saved by the optional KairoX Events add-on"),
        (name = "alarms", description = "Alarms that others push: saved by the KairoX Events add-on"),
        (name = "metadata", description = "Metric and tag names, version, health"),
        (name = "security", description = "Sign-in, passwords, API keys, users, groups, metric access rules and the audit log"),
        (name = "connectors", description = "Connectors that find this server and ask for an API key"),
        (name = "jobs", description = "Background export, import and configuration backup"),
        (name = "rollups", description = "Queries run on a timer that write their result to another metric"),
        (name = "settings", description = "Server settings, viewable and editable by the admin"),
        (name = "cluster", description = "Cluster members, shard owners and routing counters"),
        (name = "assets", description = "ISA-95 asset hierarchy and the series bound to each asset"),
        (name = "compression", description = "Deadband and swinging-door compression of incoming values"),
        (name = "alerts", description = "In-app alerts on server readings (disk, memory, CPU, WAL backlog, database, cluster members)")
    )
)]
pub struct ApiDoc;

struct Security;

impl utoipa::Modify for Security {
    fn modify(&self, api: &mut utoipa::openapi::OpenApi) {
        use utoipa::openapi::security::{HttpAuthScheme, HttpBuilder, SecurityScheme};
        let c = api.components.get_or_insert_with(Default::default);
        c.add_security_scheme(
            "bearer",
            SecurityScheme::Http(
                HttpBuilder::new().scheme(HttpAuthScheme::Bearer).description(Some("An API key (kx_...)")).build(),
            ),
        );
        c.add_security_scheme(
            "basic",
            SecurityScheme::Http(
                HttpBuilder::new()
                    .scheme(HttpAuthScheme::Basic)
                    .description(Some(
                        "a user name and password (admin or a local user), or any user name and an API key",
                    ))
                    .build(),
            ),
        );
    }
}

/// The spec as pretty JSON.
pub fn json() -> String {
    ApiDoc::openapi().to_pretty_json().expect("openapi serializes")
}

// ---- schemas -------------------------------------------------------------

/// Data quality of a value (OPC UA severity). KairoX extension.
#[derive(Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum Quality {
    Good,
    Uncertain,
    Bad,
}

/// `[timestamp_ms, value]` or `[timestamp_ms, value, quality]`. The value is a
/// number (or a numeric string), a boolean, text (any other string, such as
/// a state name) or a flat array of 1 to 65,536 numbers; quality may also be an OPC UA StatusCode. A fourth
/// element is the server timestamp (quality may then be `null`).
#[derive(Serialize, Deserialize, ToSchema)]
#[schema(value_type = Vec<serde_json::Value>, example = json!([1700000000000i64, 42.5]))]
pub struct DataPoint(Vec<J>);

/// One metric in a write. Give `datapoints`, or `timestamp` and `value`, or both.
#[derive(Serialize, Deserialize, ToSchema)]
#[schema(example = json!({"name": "boiler.temp", "tags": {"site": "plant1"}, "datapoints": [[1700000000000i64, 81.2], [1700000001000i64, 0, "bad"]]}))]
pub struct Metric {
    /// Up to 4,096 bytes.
    pub name: String,
    /// 1 to 256 tags; names and values non-empty, up to 4,096 bytes.
    pub tags: std::collections::BTreeMap<String, String>,
    pub datapoints: Option<Vec<DataPoint>>,
    /// Milliseconds since the epoch (single-point form).
    pub timestamp: Option<i64>,
    /// A number, a boolean, text or a flat array of numbers.
    #[schema(value_type = Object, example = json!(42.5))]
    pub value: Option<J>,
    pub quality: Option<Quality>,
    /// Server timestamp of the single-point form, in ms.
    pub server_timestamp: Option<i64>,
    /// Fixes the type of every value: `string` (numeric strings stay text),
    /// `boolean` (also 0, 1, "true", "false"), `long` or `double` (no text), `array`.
    /// Other types are ignored.
    #[serde(rename = "type")]
    pub kind: Option<String>,
}

#[derive(Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum TimeUnit {
    Milliseconds,
    Seconds,
    Minutes,
    Hours,
    Days,
    Weeks,
    Months,
    Years,
}

#[derive(Serialize, Deserialize, ToSchema)]
pub struct RelativeTime {
    pub value: i64,
    pub unit: TimeUnit,
}

#[derive(Serialize, Deserialize, ToSchema)]
pub struct GroupBy {
    /// `tag`, `time`, `value` or `bin`.
    pub name: String,
    /// `tag`: the tag names to group by.
    pub tags: Option<Vec<String>>,
    /// `value`: a whole number of at least 1; `time`: a relative time.
    #[schema(value_type = Object, example = json!({"value": 1, "unit": "hours"}))]
    pub range_size: Option<J>,
    /// `time`: number of groups the ranges cycle through (24 hours a day).
    pub group_count: Option<u64>,
    /// `bin`: bin boundaries; a point's bin is how many are at or below its value.
    pub bins: Option<Vec<f64>>,
}

/// One step of the aggregator chain; fields beyond `name` depend on the
/// aggregator (see the aggregator reference).
#[derive(Serialize, Deserialize, ToSchema)]
pub struct Aggregator {
    pub name: String,
    pub sampling: Option<RelativeTime>,
    pub align_sampling: Option<bool>,
    pub align_start_time: Option<bool>,
    pub align_end_time: Option<bool>,
    pub time_zone: Option<String>,
    /// `percentile`: 0 to 1.
    pub percentile: Option<f64>,
    /// `div`.
    pub divisor: Option<f64>,
    /// `scale`.
    pub factor: Option<f64>,
    /// `rate`, `sampler`.
    pub unit: Option<TimeUnit>,
    /// `filter`: `lt`, `lte`, `gt`, `gte`, `equal` (default) or `ne`; points that match are dropped.
    pub filter_op: Option<String>,
    /// `filter`.
    pub threshold: Option<f64>,
    /// `trim`: `first`, `last` or `both`. `gaps`: `true` drops empty buckets before and after the data.
    #[schema(value_type = Option<Object>)]
    pub trim: Option<J>,
    /// `sma`: window size in points.
    pub size: Option<u64>,
    /// `score`: thresholds; a point scores how many it is above.
    pub thresholds: Option<Vec<ScoreThreshold>>,
    /// `score`: `ascending` (default) or `descending`.
    pub order: Option<String>,
    /// `save_as`: the metric to write the result to (needs write access).
    pub metric_name: Option<String>,
    /// `save_as`: extra tags on the saved series.
    pub tags: Option<std::collections::BTreeMap<String, String>>,
    /// `save_as`: accepted for KairosDB compatibility and ignored.
    pub ttl: Option<i64>,
    /// `save_as`: add a `saved_from` tag naming the source metric (default true).
    pub add_saved_from: Option<bool>,
    /// `twa` and `interpolate`: `linear` (default) or `step`.
    pub interpolation: Option<String>,
    /// `duration_in_state`: the state to time: a number, boolean or string.
    #[schema(value_type = Object, example = json!("RUNNING"))]
    pub state: Option<J>,
}

#[derive(Serialize, Deserialize, ToSchema)]
pub struct ScoreThreshold {
    pub value: f64,
    /// `superior` (default): counts when the value is above; `inferior`: at or above.
    pub boundary: Option<String>,
}

/// KairoX extension. The metric's `aggregators` run on each series on its own;
/// then the series of a group are combined per time bucket, by each aggregator
/// listed here. Needs an aggregator with a `sampling`.
#[derive(Serialize, Deserialize, ToSchema)]
#[schema(example = json!({"aggregators": ["min", "max", "avg", "sum"]}))]
pub struct AcrossSeries {
    /// One result comes back per aggregator (and group).
    pub aggregators: Vec<AcrossAggregator>,
}

#[derive(Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum AcrossAggregator {
    Avg,
    Count,
    Max,
    Min,
    Sum,
}

/// How a result of an `across_series` query was made.
#[derive(Serialize, Deserialize, ToSchema)]
pub struct AcrossSeriesResult {
    pub aggregator: AcrossAggregator,
    /// Series with points in the group.
    pub series: u64,
    /// `[timestamp, n]`: how many series had a value in each time bucket.
    #[schema(value_type = Vec<Vec<i64>>, example = json!([[1767225600000i64, 3]]))]
    pub series_count: Vec<(i64, i64)>,
}

#[derive(Serialize, Deserialize, ToSchema)]
pub struct MetricQuery {
    pub name: String,
    /// Tag filter: each tag maps to one value or a list of accepted values.
    #[schema(value_type = Object, example = json!({"host": ["a", "b"], "dc": "x"}))]
    pub tags: Option<J>,
    pub group_by: Option<Vec<GroupBy>>,
    pub aggregators: Option<Vec<Aggregator>>,
    /// KairoX extension: aggregate per series first, then across series.
    pub across_series: Option<AcrossSeries>,
    /// Most points to use per group; with `across_series`, most values per result.
    pub limit: Option<u64>,
    /// `asc` (default) or `desc`.
    pub order: Option<String>,
    /// KairoX extension, raw queries only: values as `[timestamp, value, quality]`.
    pub include_quality: Option<bool>,
    /// KairoX extension, raw queries only: values as
    /// `[timestamp, value, quality, server_timestamp]` (`null` when unknown).
    pub include_server_time: Option<bool>,
}

/// Give a start (absolute or relative); the end defaults to now.
#[derive(Serialize, Deserialize, ToSchema)]
#[schema(example = json!({"start_relative": {"value": 1, "unit": "hours"}, "metrics": [{"name": "boiler.temp", "aggregators": [{"name": "avg", "sampling": {"value": 1, "unit": "minutes"}}]}]}))]
pub struct QueryRequest {
    pub start_absolute: Option<i64>,
    pub start_relative: Option<RelativeTime>,
    pub end_absolute: Option<i64>,
    pub end_relative: Option<RelativeTime>,
    /// IANA time zone for calendar buckets, e.g. `Europe/Berlin`.
    pub time_zone: Option<String>,
    /// Seconds a cached read of the same metric, range, time zone and tags
    /// may be reused (KairosDB's query cache). `0` refreshes the entry.
    pub cache_time: Option<i64>,
    /// KairoX extension: split reads on (`true`) or off (`false`) for this
    /// query, overriding the `split_reads` setting. Results are the same.
    pub split_reads: Option<bool>,
    pub metrics: Vec<MetricQuery>,
}

#[derive(Serialize, Deserialize, ToSchema)]
pub struct SeriesResult {
    pub name: String,
    pub tags: std::collections::BTreeMap<String, Vec<String>>,
    #[schema(value_type = Vec<Object>)]
    pub group_by: Option<Vec<J>>,
    /// Only in answers to `across_series` queries.
    pub across_series: Option<AcrossSeriesResult>,
    pub values: Vec<DataPoint>,
}

#[derive(Serialize, Deserialize, ToSchema)]
pub struct MetricResult {
    /// Points read, counted after `limit`.
    pub sample_size: u64,
    pub results: Vec<SeriesResult>,
}

#[derive(Serialize, Deserialize, ToSchema)]
pub struct QueryResponse {
    pub queries: Vec<MetricResult>,
}

#[derive(Serialize, Deserialize, ToSchema)]
pub struct Errors {
    pub errors: Vec<String>,
}

#[derive(Serialize, Deserialize, ToSchema)]
pub struct Results {
    pub results: Vec<String>,
}

#[derive(Serialize, Deserialize, ToSchema)]
pub struct Version {
    pub version: String,
}

#[derive(Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum AccessMode {
    Passwordless,
    Mixed,
    Authenticated,
}

#[derive(Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum Permission {
    Read,
    Write,
    ReadWrite,
}

#[derive(Serialize, Deserialize, ToSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Principal {
    Anonymous,
    /// The built-in admin account.
    Admin,
    /// A local user; administrators may do everything.
    User {
        name: String,
        admin: bool,
        groups: Vec<String>,
        /// Full name, or the user name when none is recorded.
        full_name: String,
    },
    /// `rules`: what the key may do on which metrics. `permission` and
    /// `metrics` summarise them for older clients.
    ApiKey {
        id: String,
        permission: Permission,
        metrics: Vec<String>,
        rules: Vec<KeyRule>,
        /// When the key stops working (milliseconds since the epoch); null: never.
        #[serde(default)]
        expires: Option<i64>,
    },
}

/// One rule of an API key: `permission` on the metrics matching `pattern`
/// (`*` is every metric).
#[derive(Serialize, Deserialize, ToSchema)]
pub struct KeyRule {
    pub pattern: String,
    pub permission: Permission,
    /// Only series with these tag values: for every tag listed, a series
    /// must carry one of its values (`{"site": ["plant1"]}`). Empty or left
    /// out: every series of the matching metrics.
    #[serde(default)]
    pub tags: std::collections::BTreeMap<String, Vec<String>>,
}

#[derive(Serialize, Deserialize, ToSchema)]
pub struct AuthStatus {
    pub access_mode: AccessMode,
    /// The caller may write something: some metrics, assets, annotations.
    pub can_write: bool,
    /// True until the admin password is set.
    pub setup_required: bool,
    /// False while the security records cannot be read.
    pub ready: bool,
    pub principal: Principal,
    pub policy: SecurityPolicy,
    /// System use notification to show before sign-in (`security.login_banner`); empty: none.
    pub login_banner: String,
    /// The person must accept the notice (`accept_banner` on login).
    pub login_banner_must_accept: bool,
}

#[derive(Serialize, Deserialize, ToSchema)]
pub struct ApiKey {
    pub id: String,
    pub name: String,
    /// Summary of `rules` for older clients: the widest permission.
    pub permission: Permission,
    /// Summary of `rules` for older clients: every pattern; empty when a
    /// rule covers every metric.
    pub metrics: Vec<String>,
    /// What the key may do on which metrics; it may do what any rule allows.
    pub rules: Vec<KeyRule>,
    /// Milliseconds since the epoch.
    pub created: i64,
    /// When the key stops working (milliseconds since the epoch); absent: never.
    #[serde(default)]
    pub expires: Option<i64>,
}

#[derive(Serialize, Deserialize, ToSchema)]
pub struct KeyList {
    pub keys: Vec<ApiKey>,
}

#[derive(Serialize, Deserialize, ToSchema)]
pub struct NewKey {
    pub name: String,
    /// One permission for every pattern of `metrics`. Leave out when
    /// giving `rules`.
    #[serde(default)]
    pub permission: Option<Permission>,
    /// Limit the key to metrics matching these patterns (`plant1.*`); leave
    /// out for every metric.
    #[serde(default)]
    pub metrics: Option<Vec<String>>,
    /// Several pattern and permission pairs (`metric1` read, `metric2`
    /// write); replaces `permission` and `metrics`.
    #[serde(default)]
    pub rules: Option<Vec<KeyRule>>,
    /// When the key stops working (milliseconds since the epoch, in the
    /// future). Leave out for a key that never expires; required within
    /// `security.api_key_max_days` when that is set.
    #[serde(default)]
    pub expires: Option<i64>,
}

/// Change a key: members left out stay as they are.
#[derive(Serialize, Deserialize, ToSchema)]
pub struct KeyUpdate {
    #[serde(default)]
    pub name: Option<String>,
    /// New expiry (milliseconds since the epoch); `null` removes it (not
    /// allowed when a longest key life is set).
    #[serde(default)]
    pub expires: Option<i64>,
}

#[derive(Serialize, Deserialize, ToSchema)]
pub struct UpdatedKey {
    pub key: ApiKey,
}

/// An account locked after failed sign-ins or signatures.
#[derive(Serialize, Deserialize, ToSchema)]
pub struct Lockout {
    /// The account name (`admin` for the built-in administrator).
    pub user: String,
    /// Failed attempts in the current window (milliseconds since the epoch).
    pub failures: Vec<i64>,
    /// Locked until then (milliseconds since the epoch).
    pub locked_until: i64,
    /// When the lock began.
    pub locked_at: i64,
    /// Client address of the attempt that locked the account.
    pub source: String,
}

#[derive(Serialize, Deserialize, ToSchema)]
pub struct LockoutList {
    pub lockouts: Vec<Lockout>,
}

/// A local user (never the password hash).
#[derive(Serialize, Deserialize, ToSchema)]
pub struct User {
    /// 1 to 64 of `a-z 0-9 . _ -`.
    pub name: String,
    /// Administrators may do everything the built-in admin can.
    pub admin: bool,
    pub groups: Vec<String>,
    /// A disabled user cannot sign in.
    pub disabled: bool,
    /// The person's full name, recorded with their electronic signatures.
    #[serde(default)]
    pub full_name: Option<String>,
    /// Milliseconds since the epoch.
    pub created: i64,
}

#[derive(Serialize, Deserialize, ToSchema)]
pub struct NewUser {
    pub name: String,
    /// The person's full name (for electronic signatures).
    #[serde(default)]
    pub full_name: Option<String>,
    /// At least `password_min_length` characters (default 12).
    pub password: String,
    #[serde(default)]
    pub admin: Option<bool>,
    #[serde(default)]
    pub groups: Option<Vec<String>>,
}

/// Fields left out stay as they are. A new password or disabling ends the
/// user's sessions.
#[derive(Serialize, Deserialize, ToSchema)]
pub struct UserUpdate {
    pub full_name: Option<String>,
    pub password: Option<String>,
    pub admin: Option<bool>,
    pub groups: Option<Vec<String>>,
    pub disabled: Option<bool>,
}

#[derive(Serialize, Deserialize, ToSchema)]
pub struct UserList {
    pub users: Vec<User>,
}

#[derive(Serialize, Deserialize, ToSchema)]
pub struct Group {
    pub name: String,
    pub description: String,
    /// Milliseconds since the epoch.
    pub created: i64,
    /// User names (only in lists).
    #[serde(default)]
    pub members: Option<Vec<String>>,
}

#[derive(Serialize, Deserialize, ToSchema)]
pub struct NewGroup {
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
}

#[derive(Serialize, Deserialize, ToSchema)]
pub struct GroupUpdate {
    pub description: String,
}

#[derive(Serialize, Deserialize, ToSchema)]
pub struct GroupList {
    pub groups: Vec<Group>,
}

/// Who a rule is for.
#[derive(Serialize, Deserialize, ToSchema)]
pub struct Subject {
    pub kind: SubjectKind,
    pub name: String,
}

#[derive(Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum SubjectKind {
    User,
    Group,
}

/// A grant: the subject may read and/or write the metrics matching the
/// pattern. In mixed mode a metric named by any rule is protected; in
/// authenticated mode users get only what rules grant.
#[derive(Serialize, Deserialize, ToSchema)]
pub struct AclRule {
    pub id: String,
    pub subject: Subject,
    /// Exact name, `prefix.*` or a glob with `*`.
    pub pattern: String,
    pub permission: Permission,
    /// Only series with these tag values: for every tag listed, a series
    /// must carry one of its values (`{"site": ["plant1"]}`). Empty or left
    /// out: every series of the matching metrics.
    #[serde(default)]
    pub tags: std::collections::BTreeMap<String, Vec<String>>,
    /// Milliseconds since the epoch.
    pub created: i64,
}

#[derive(Serialize, Deserialize, ToSchema)]
pub struct NewRule {
    pub subject: Subject,
    pub pattern: String,
    pub permission: Permission,
    /// Only series with these tag values: for every tag listed, a series
    /// must carry one of its values (`{"site": ["plant1"]}`). Empty or left
    /// out: every series of the matching metrics.
    #[serde(default)]
    pub tags: std::collections::BTreeMap<String, Vec<String>>,
}

#[derive(Serialize, Deserialize, ToSchema)]
pub struct RuleList {
    pub rules: Vec<AclRule>,
}

/// Whose access to test: a user, an API key (by id) or anonymous clients.
#[derive(Serialize, Deserialize, ToSchema)]
pub struct CheckSubject {
    pub kind: CheckKind,
    /// User name or key id; leave out for anonymous.
    #[serde(default)]
    pub name: Option<String>,
}

#[derive(Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum CheckKind {
    User,
    ApiKey,
    Anonymous,
}

#[derive(Serialize, Deserialize, ToSchema)]
pub struct AccessCheck {
    pub subject: CheckSubject,
    pub metric: String,
    /// The tags of one series (`{"site": "plant1"}`), to check that series;
    /// left out: what the subject may do with the metric at all.
    #[serde(default)]
    pub tags: Option<std::collections::BTreeMap<String, String>>,
}

#[derive(Serialize, Deserialize, ToSchema)]
pub struct AccessCheckResult {
    /// Without `tags`: some or all series may be read.
    pub read: bool,
    pub write: bool,
    /// Reading is limited to the series meeting one of these tag conditions;
    /// `null` when every series (or none) may be read.
    pub read_tags: Option<Vec<std::collections::BTreeMap<String, Vec<String>>>>,
    pub write_tags: Option<Vec<std::collections::BTreeMap<String, Vec<String>>>>,
    /// Why, in plain words.
    pub reason: String,
}

/// `off`: no certificates asked for. `optional`: a mapped certificate signs
/// the client in; passwords and API keys keep working. `required`: every API
/// request needs a trusted certificate (except from the server itself).
#[derive(Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum CertMode {
    Off,
    Optional,
    Required,
}

/// `subject`: the full distinguished name (`CN=line1, O=Plant`) or, without
/// `=`, the common name. `san`: a DNS name, e-mail, URI or IP address.
/// `fingerprint`: SHA-256 of the certificate in hex.
#[derive(Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum CertField {
    Subject,
    San,
    Fingerprint,
}

/// Who a certificate signs in as: `{"kind": "user", "name": "op"}` or
/// `{"kind": "api_key", "name": "<key id>"}`.
#[derive(Serialize, Deserialize, ToSchema)]
pub struct CertTarget {
    pub kind: CertTargetKind,
    pub name: String,
}

#[derive(Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum CertTargetKind {
    User,
    ApiKey,
}

#[derive(Serialize, Deserialize, ToSchema)]
pub struct CertInfo {
    pub subject: String,
    pub common_name: String,
    pub sans: Vec<String>,
    pub issuer: String,
    /// Hex SHA-256 of the certificate.
    pub fingerprint: String,
    /// Milliseconds since the epoch.
    pub not_after: i64,
    pub is_ca: bool,
}

#[derive(Serialize, Deserialize, ToSchema)]
pub struct CertMapping {
    pub id: String,
    pub field: CertField,
    pub value: String,
    pub target: CertTarget,
    /// `user:<name>` or `api_key:<id>`.
    #[serde(default)]
    pub target_label: Option<String>,
    pub created: i64,
}

#[derive(Serialize, Deserialize, ToSchema)]
pub struct NewCertMapping {
    pub field: CertField,
    pub value: String,
    pub target: CertTarget,
}

#[derive(Serialize, Deserialize, ToSchema)]
pub struct CertAuthView {
    pub mode: CertMode,
    /// A mode other than off and a CA: the HTTPS listener asks for certificates.
    pub active: bool,
    /// This listener serves HTTPS (certificates need it).
    pub https: bool,
    /// The uploaded CA certificates.
    pub ca: Vec<CertInfo>,
    pub updated: i64,
    pub mappings: Vec<CertMapping>,
}

/// Fields left out stay as they are; `ca_pem: ""` removes the CA.
#[derive(Serialize, Deserialize, ToSchema)]
pub struct CertAuthUpdate {
    pub mode: Option<CertMode>,
    /// PEM text of one or more CA certificates.
    pub ca_pem: Option<String>,
}

#[derive(Serialize, Deserialize, ToSchema)]
pub struct CertInspect {
    /// PEM text of a client certificate (and optionally its chain).
    pub pem: String,
}

#[derive(Serialize, Deserialize, ToSchema)]
pub struct CertInspectResult {
    pub certificate: CertInfo,
    /// The uploaded CA vouches for it now.
    pub trusted: bool,
    pub trust_error: Option<String>,
    pub mapping: Option<CertMapping>,
    /// `user:<name>` or `api_key:<id>`, or null.
    pub signs_in_as: Option<String>,
}

#[derive(Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum LimitTargetKind {
    User,
    Group,
    ApiKey,
}

/// `{"kind": "user", "name": "op"}`, `{"kind": "group", ...}` or
/// `{"kind": "api_key", "name": "<key id>"}`.
#[derive(Serialize, Deserialize, ToSchema)]
pub struct LimitTarget {
    pub kind: LimitTargetKind,
    pub name: String,
}

/// Caps on one caller, per node. Null or missing: unlimited.
#[derive(Serialize, Deserialize, ToSchema)]
pub struct LimitValues {
    /// Queries (query, tags query, delete) running at once; one more gets 429.
    pub max_concurrent_queries: Option<u32>,
    /// Points one query may read; past it the query stops with 413.
    pub max_points_per_query: Option<u64>,
    /// Seconds one query may run; past it the query stops with 504.
    pub max_query_seconds: Option<u32>,
    /// Points written per second; past it writes get 429 with Retry-After.
    pub ingest_points_per_second: Option<u64>,
}

#[derive(Serialize, Deserialize, ToSchema)]
pub struct LimitRecord {
    pub target: LimitTarget,
    pub max_concurrent_queries: Option<u32>,
    pub max_points_per_query: Option<u64>,
    pub max_query_seconds: Option<u32>,
    pub ingest_points_per_second: Option<u64>,
    /// Milliseconds since the epoch.
    pub updated: i64,
}

#[derive(Serialize, Deserialize, ToSchema)]
pub struct LimitList {
    pub limits: Vec<LimitRecord>,
}

#[derive(Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum AuditOutcome {
    Ok,
    /// Refused: bad credentials or not allowed.
    Denied,
    /// Allowed but failed (bad input, storage error).
    Failed,
    /// Recorded before a change ran (`security.audit_required`) and not yet
    /// replaced by its result: the change was let through, but its result
    /// could not be recorded.
    Pending,
}

/// One audit event.
#[derive(Serialize, Deserialize, ToSchema)]
pub struct AuditEvent {
    /// Set when the event was first written as `pending` (audit-safe changes).
    #[serde(default)]
    pub id: Option<String>,
    /// Milliseconds since the epoch.
    pub time: i64,
    /// `admin`, `user:<name>`, `api_key:<id>` or `anonymous`.
    pub actor: String,
    /// `auth.login`, `user.create`, `acl.delete`, `metric.delete`, `access.denied`, ...
    pub action: String,
    pub target: String,
    pub outcome: AuditOutcome,
    pub detail: String,
    /// Client IP address.
    pub source: String,
    /// The electronic signature the action was signed with (ADR 0021).
    #[serde(default)]
    pub signature: Option<Signature>,
}

/// Electronic signature block sent with an action (ADR 0021): as a `signature` member of the JSON body, or as
/// the `X-KairoX-Signature` header (JSON or base64url of JSON) for requests without a JSON body.
#[derive(Serialize, Deserialize, ToSchema)]
pub struct SignatureBlock {
    /// Your own password, entered again.
    pub password: String,
    /// `Approved`, `Reviewed`, `Performed` or `Verified`.
    pub meaning: String,
    /// Why (1 to 500 characters).
    pub reason: String,
}

/// A recorded electronic signature. It cannot be changed: `seal` is the SHA-256 of the other fields.
#[derive(Serialize, Deserialize, ToSchema)]
pub struct Signature {
    /// `admin` or `user:<name>`.
    pub signer: String,
    pub user: String,
    pub full_name: String,
    /// Milliseconds since the epoch.
    pub time: i64,
    pub meaning: String,
    pub reason: String,
    /// `corrections`, `deletes`, `settings`, `accounts` or `restores`.
    pub action: String,
    /// SHA-256 (hex) of the method, path and request body signed.
    pub change_sha256: String,
    pub seal: String,
    /// The seal matches the fields (added when listed).
    #[serde(default)]
    pub intact: Option<bool>,
}

/// Sign-in and signature rules of this server.
#[derive(Serialize, Deserialize, ToSchema)]
pub struct SecurityPolicy {
    pub password_min_length: usize,
    /// A session ends this long after sign-in.
    pub session_max_hours: u64,
    /// A session ends after this many minutes without a key press or click (0: never).
    pub session_idle_minutes: u64,
    /// Actions that need an electronic signature: `corrections`, `deletes`, `settings`, `accounts`, `restores`.
    pub signatures_required: Vec<String>,
    /// Meanings a signature may have.
    pub signature_meanings: Vec<String>,
    /// An account is locked after this many failed sign-ins or signatures (0: never).
    pub lockout_failures: u64,
    /// ... within this many minutes.
    pub lockout_window_minutes: u64,
    /// How long a lock lasts.
    pub lockout_minutes: u64,
    /// New API keys must expire within this many days (0: no limit).
    pub api_key_max_days: u64,
    /// Changes are refused while the audit log cannot record them.
    pub audit_required: bool,
}

#[derive(Serialize, Deserialize, ToSchema)]
pub struct AuditList {
    pub events: Vec<AuditEvent>,
}

#[derive(Serialize, Deserialize, ToSchema)]
pub struct CreatedKey {
    pub key: ApiKey,
    /// Shown once; only its hash is stored.
    pub secret: String,
}

#[derive(Serialize, Deserialize, ToSchema)]
pub struct Setup {
    /// The one-time token from the server log.
    pub token: String,
    pub password: String,
}

#[derive(Serialize, Deserialize, ToSchema)]
pub struct Login {
    pub username: String,
    pub password: String,
    /// The person accepted the system use notice; required when
    /// `login_banner_must_accept` is true.
    #[serde(default)]
    pub accept_banner: Option<bool>,
}

#[derive(Serialize, Deserialize, ToSchema)]
pub struct PasswordChange {
    pub current: String,
    pub new: String,
}

#[derive(Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum ExportFormat {
    Jsonl,
    Csv,
    Parquet,
}

#[derive(Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum ExportCompression {
    Zstd,
    Gzip,
    None,
}

#[derive(Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum ImportFormat {
    Auto,
    Jsonl,
    Json,
    Csv,
    Parquet,
}

/// A job to start. `export` needs read access; `import_kairosdb` and
/// `config_backup` need admin.
#[derive(Serialize, Deserialize, ToSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum NewJob {
    Export {
        /// Metric names or `*` patterns. May be missing when `events` is given.
        metrics: Vec<String>,
        /// Streams of events and alarms, or `*` patterns. They go to a file
        /// `events.jsonl` of their own. Needs the KairoX Events add-on.
        events: Option<Vec<String>>,
        /// Tag filter: each tag maps to accepted values.
        tags: Option<std::collections::BTreeMap<String, Vec<String>>>,
        /// Milliseconds since the epoch, inclusive.
        start: i64,
        /// Inclusive; defaults to now.
        end: Option<i64>,
        format: Option<ExportFormat>,
        /// For jsonl and csv (default zstd); Parquet compresses inside.
        compression: Option<ExportCompression>,
        /// Encrypt the files (`.kxenc`) with this passphrase, at least 12
        /// characters. Never stored or returned; an import needs it again.
        passphrase: Option<String>,
    },
    /// Import a file from the job storage location (`[jobs] storage`);
    /// needs write access. Uploads go to `POST /api/v1/jobs/import`.
    Import {
        /// File name relative to the location, e.g. `<job id>/data.jsonl.zst`.
        source: String,
        format: Option<ImportFormat>,
        dry_run: Option<bool>,
        /// For encrypted files. Never stored or returned.
        passphrase: Option<String>,
    },
    /// Copy points out of a KairosDB 1.x keyspace in Cassandra (Cassandra
    /// backend only). Importing twice overwrites, never duplicates.
    ImportKairosdb {
        /// Default `kairosdb`.
        keyspace: Option<String>,
        /// `host:port` of the KairosDB cluster; default: KairoX's own.
        contact_points: Option<Vec<String>>,
        /// Metric names; default: every metric.
        metrics: Option<Vec<String>>,
        metric_prefix: Option<String>,
        /// Milliseconds since the epoch, inclusive; default: everything.
        start: Option<i64>,
        end: Option<i64>,
        /// Put in front of every metric name in KairoX, e.g. `old.`.
        rename_prefix: Option<String>,
        /// Read and count, write nothing.
        dry_run: Option<bool>,
    },
    ConfigBackup {
        /// At least 12 characters. Never stored or returned.
        passphrase: String,
        /// Include the node's config file. Default true.
        include_config: Option<bool>,
    },
    /// Apply a compression rule to stored points (admin): delete the points
    /// the rule would not have kept. Only points between two kept points
    /// go, so a job cut short leaves no hole. Cassandra frees the space
    /// after compaction (`gc_grace_seconds`).
    Compress {
        /// Metric names or `*` patterns.
        metrics: Vec<String>,
        tags: Option<std::collections::BTreeMap<String, Vec<String>>>,
        /// Milliseconds since the epoch, inclusive.
        start: i64,
        /// Inclusive; at most 10 minutes ago (the default).
        end: Option<i64>,
        /// Its `metric` is ignored: the rule is applied to each metric.
        rule: CompressionRule,
        /// Count what would go, delete nothing.
        dry_run: Option<bool>,
    },
    /// Pack closed hours of stored points into compressed (Gorilla) blocks
    /// (admin, Cassandra backend). Queries return the same points; the
    /// summary reports the bytes before and after. Safe to stop any time.
    PackBlocks {
        /// Metric names or `*` patterns; default: every metric.
        metrics: Option<Vec<String>>,
        /// Only hours that ended at least this many hours ago (1 to 8760, default 24).
        min_age_hours: Option<u32>,
        /// Count and measure, write nothing.
        dry_run: Option<bool>,
    },
    /// Copy every table of the data keyspace into one file (admin,
    /// Cassandra backend), kept with the other job files. Security records
    /// are saved by `config_backup`.
    DbSnapshot {
        /// Days to keep it; 0 keeps it until deleted. Default 30.
        keep_days: Option<u32>,
        /// Read only: the file name of an uploaded snapshot
        /// (`POST /api/v1/jobs/snapshots/upload`).
        uploaded: Option<String>,
    },
    /// Write a snapshot back (admin). The file is checked completely first.
    DbRestore {
        /// Id of the `db_snapshot` job.
        snapshot: String,
        /// `merge` (default): overwrite rows with the same key, keep newer
        /// data. `replace`: empty the tables first.
        mode: Option<RestoreMode>,
        /// Only check the file.
        dry_run: Option<bool>,
        /// `RESTORE`, unless `dry_run`.
        confirm: Option<String>,
    },
}

#[derive(Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum RestoreMode {
    Merge,
    Replace,
}

#[derive(Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum JobStatus {
    Queued,
    Running,
    Succeeded,
    Failed,
    Cancelled,
}

#[derive(Serialize, Deserialize, ToSchema)]
pub struct JobProgress {
    pub done: u64,
    /// 0 until known.
    pub total: u64,
    pub points: u64,
}

#[derive(Serialize, Deserialize, ToSchema)]
pub struct JobFile {
    pub name: String,
    pub bytes: u64,
    pub sha256: String,
}

#[derive(Serialize, Deserialize, ToSchema)]
pub struct Job {
    pub id: String,
    /// What the job does: the request that started it, with a `type`
    /// (`export`, `import` or `config_backup`).
    #[schema(value_type = Object)]
    pub spec: J,
    pub status: JobStatus,
    /// `admin`, `api_key:<id>` or `anonymous`.
    pub owner: String,
    pub created: i64,
    pub started: Option<i64>,
    pub finished: Option<i64>,
    /// When the job and its files are deleted.
    pub expires: Option<i64>,
    pub progress: JobProgress,
    pub files: Vec<JobFile>,
    /// The object storage location holding the files (under `<location>/<id>/`),
    /// or null when they are on the node's disk.
    pub location: Option<String>,
    pub error: Option<String>,
    /// The cluster node that ran the job. Without job storage (`location`
    /// null) its files are on that node's disk only.
    pub node: Option<String>,
    /// Export: metrics, points, missing names. Import: points, metrics,
    /// rejected, errors. Backup: records, config_included.
    #[schema(value_type = Object)]
    pub summary: Option<J>,
}

#[derive(Serialize, Deserialize, ToSchema)]
pub struct StorageTest {
    pub ok: bool,
    pub location: String,
    /// `s3`, `azure`, `gcs`, `local` or `memory`; null for the node's disk.
    pub provider: Option<String>,
    /// "connected: ..." or what went wrong ("bucket not found", "access denied", ...).
    pub message: String,
    pub millis: u64,
}

#[derive(Serialize, Deserialize, ToSchema)]
pub struct JobList {
    pub jobs: Vec<Job>,
}

/// What a schedule starts each time.
#[derive(Serialize, Deserialize, ToSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ScheduledJob {
    Export {
        metrics: Vec<String>,
        /// Streams of events and alarms, or `*` patterns.
        events: Option<Vec<String>>,
        tags: Option<std::collections::BTreeMap<String, Vec<String>>>,
        /// Each run exports the hours before it (1 to 87600).
        lookback_hours: u32,
        format: Option<ExportFormat>,
        compression: Option<ExportCompression>,
        /// Encrypt each export. Stored with the security records for
        /// unattended runs; never returned.
        passphrase: Option<String>,
        /// True when the exports are encrypted.
        #[schema(read_only)]
        encrypted: Option<bool>,
    },
    ConfigBackup {
        /// At least 12 characters. Stored with the security records for
        /// unattended runs; never returned.
        passphrase: Option<String>,
        include_config: Option<bool>,
    },
    /// Pack hours older than `min_age_hours` (default 24) into compressed blocks.
    PackBlocks { min_age_hours: Option<u32> },
    /// A database snapshot, kept `keep_days` (default 30, 0: until deleted).
    DbSnapshot { keep_days: Option<u32> },
}

#[derive(Serialize, Deserialize, ToSchema)]
pub struct NewSchedule {
    pub name: String,
    /// Hours between runs (1 to 8760).
    pub every_hours: u32,
    /// First run, ms since the epoch; default one interval from now.
    pub first_run: Option<i64>,
    pub job: ScheduledJob,
}

#[derive(Serialize, Deserialize, ToSchema)]
pub struct Schedule {
    pub id: String,
    pub name: String,
    pub every_hours: u32,
    pub next_run: i64,
    /// False while paused: it stays in the list but does not run.
    pub enabled: bool,
    pub job: ScheduledJob,
    pub owner: String,
    pub created: i64,
    pub last_run: Option<i64>,
    /// The job the last run started.
    pub last_job: Option<String>,
    pub last_error: Option<String>,
}

#[derive(Serialize, Deserialize, ToSchema)]
pub struct ScheduleUpdate {
    /// False pauses the schedule, true resumes it. Runs missed while paused are skipped.
    pub enabled: bool,
}

#[derive(Serialize, Deserialize, ToSchema)]
pub struct ScheduleList {
    pub schedules: Vec<Schedule>,
}

/// A roll-up task, as in KairosDB 1.3.
#[derive(Serialize, Deserialize, ToSchema)]
pub struct RollupTask {
    /// Set by the server; leave it out when creating.
    pub id: Option<String>,
    pub name: String,
    /// How often the task runs.
    pub execution_interval: RelativeTime,
    pub rollups: Vec<Rollup>,
    /// KairoX extension: calculate a period again when readings arrive for it
    /// after it is over, or its readings are corrected or deleted. Off by default.
    pub recalculate_late: Option<bool>,
}

#[derive(Serialize, Deserialize, ToSchema)]
pub struct Rollup {
    /// Metric the result is written to.
    pub save_as: String,
    /// A query with at least one range aggregator per metric.
    pub query: QueryRequest,
}

#[derive(Serialize, Deserialize, ToSchema)]
pub struct RollupCreated {
    pub id: String,
    pub name: String,
    /// `{"url": "/api/v1/rollups/{id}"}`.
    #[schema(value_type = Object)]
    pub attributes: serde_json::Value,
}

#[derive(Serialize, Deserialize, ToSchema)]
pub struct RollupRunStatus {
    pub metric_name: String,
    pub save_as: String,
    /// RFC 3339.
    pub last_executed: String,
    /// Milliseconds since the epoch.
    pub last_execution_time: i64,
    pub data_point_count: u64,
    /// Milliseconds.
    pub execution_length: i64,
    pub error_message: Option<String>,
}

#[derive(Serialize, Deserialize, ToSchema)]
pub struct RollupStatus {
    pub statuses: Vec<RollupRunStatus>,
    /// RFC 3339; absent after a run started by hand.
    pub next_scheduled: Option<String>,
    /// The last time late values made it calculate periods again.
    pub recalculated: Option<RollupRecalculated>,
}

#[derive(Serialize, Deserialize, ToSchema)]
pub struct RollupRecalculated {
    /// Milliseconds since the epoch.
    pub at: i64,
    /// Values in the periods calculated again.
    pub values: u64,
}

#[derive(Serialize, Deserialize, ToSchema)]
pub struct RestoreRequest {
    /// The `.kxbackup` file, base64.
    pub file: String,
    pub passphrase: String,
    /// `RESTORE` applies the backup; anything else only previews it.
    pub confirm: Option<String>,
}

#[derive(Serialize, Deserialize, ToSchema)]
pub struct RestoreReport {
    pub created: i64,
    pub kairox: String,
    /// Record keys only; values stay secret.
    pub added: Vec<String>,
    pub changed: Vec<String>,
    pub removed: Vec<String>,
    pub unchanged: u64,
    /// The config file in the backup, to copy into place by hand.
    pub config: Option<String>,
    pub applied: bool,
}

// ---- paths ---------------------------------------------------------------

/// Write data points (JSON, optionally gzip). One metric object or an array.
#[utoipa::path(post, path = "/api/v1/datapoints", tag = "data",
    request_body(content = Vec<Metric>),
    responses(
        (status = 204, description = "Written to the write-ahead log"),
        (status = 400, description = "Invalid body", body = Errors),
        (status = 429, description = "Over the caller's ingest rate limit; retry after Retry-After seconds", body = Errors),
        (status = 503, description = "WAL full or storage down: retry", body = Errors)
    ),
    security((), ("bearer" = []), ("basic" = [])))]
fn write() {}

/// Run a query.
#[utoipa::path(post, path = "/api/v1/datapoints/query", tag = "data", request_body = QueryRequest,
    responses(
        (status = 200, body = QueryResponse),
        (status = 400, description = "Invalid query", body = Errors),
        (status = 409, description = "Cancelled with DELETE /api/v1/queries/{id}", body = Errors),
        (status = 413, description = "Reads more points than the caller's limit", body = Errors),
        (status = 429, description = "The caller already runs as many queries as its limit allows", body = Errors),
        (status = 504, description = "Ran longer than the caller's query time limit", body = Errors),
        (status = 503, description = "Every query slot is busy, or storage is down: retry", body = Errors)
    ),
    security((), ("bearer" = []), ("basic" = [])))]
fn query() {}

/// Queries running on this node now (KairoX extension, admin): query,
/// query/tags and delete requests, oldest first.
#[utoipa::path(get, path = "/api/v1/queries", tag = "metadata",
    responses(
        (status = 200, description = "Running queries", body = Object, example = json!({"queries": [
            {"id": 7, "kind": "query", "metrics": ["energy.meter.voltage"], "principal": "api_key:3f2a", "started": 1_796_918_400_000_i64}
        ]})),
        (status = 401, body = Errors), (status = 403, body = Errors)
    ),
    security(("bearer" = []), ("basic" = [])))]
fn list_queries() {}

/// Cancel a running query (KairoX extension, admin). Its storage reads stop
/// and its client gets 409 "query cancelled".
#[utoipa::path(delete, path = "/api/v1/queries/{id}", tag = "metadata", params(("id" = u64, Path)),
    responses((status = 204, description = "Cancelled"), (status = 404, description = "Not running", body = Errors),
        (status = 401, body = Errors), (status = 403, body = Errors)),
    security(("bearer" = []), ("basic" = [])))]
fn kill_query() {}

/// Tags of the series a query matches, without values.
#[utoipa::path(post, path = "/api/v1/datapoints/query/tags", tag = "data", request_body = QueryRequest,
    responses((status = 200, body = QueryResponse), (status = 400, body = Errors)),
    security((), ("bearer" = []), ("basic" = [])))]
fn query_tags() {}

/// Values to correct in one series, in the write format, plus a reason.
#[derive(Serialize, Deserialize, ToSchema)]
#[schema(example = json!({"name": "flow", "tags": {"line": "1"}, "reason": "meter recalibrated", "datapoints": [[1700000000000i64, 12.0]]}))]
pub struct Correction {
    pub name: String,
    /// The series' full tag set.
    pub tags: std::collections::BTreeMap<String, String>,
    pub datapoints: Vec<DataPoint>,
    /// Why; kept in the history. At most 4,096 bytes.
    pub reason: Option<String>,
}

#[derive(Serialize, Deserialize, ToSchema)]
pub struct Corrected {
    pub corrected: u64,
}

#[derive(Serialize, Deserialize, ToSchema)]
pub struct CorrectionQuery {
    pub metric: String,
    /// Tag filter: each tag maps to one value or a list of accepted values.
    #[schema(value_type = Object)]
    pub tags: Option<J>,
    /// Default 0.
    pub start_absolute: Option<i64>,
    /// Default now.
    pub end_absolute: Option<i64>,
}

/// Per series, per corrected timestamp, every correction oldest first:
/// `{"at", "by", "reason", "before", "after"}`; `before` of the first is the
/// original (`null` if the correction added the value).
#[derive(Serialize, Deserialize, ToSchema)]
#[schema(example = json!({"metric": "flow", "results": [{"tags": {"line": "1"}, "corrections": [{"timestamp": 1700000000000i64, "history": [{"at": 1700000100000i64, "by": "admin", "reason": "meter recalibrated", "before": {"value": 12.5, "quality": "bad"}, "after": {"value": 12.0, "quality": "good"}}]}]}]}))]
pub struct CorrectionHistory {
    pub metric: String,
    #[schema(value_type = Vec<Object>)]
    pub results: Vec<J>,
}

/// Correct values and keep the originals. The new values replace the old
/// ones for every query; the old ones go to the history. Needs write access.
#[utoipa::path(post, path = "/api/v1/datapoints/corrections", tag = "data", request_body = Correction,
    responses((status = 200, body = Corrected), (status = 400, body = Errors), (status = 403, body = Errors)),
    security((), ("bearer" = []), ("basic" = [])))]
fn correct() {}

/// The correction history of a metric's series in a time range.
#[utoipa::path(post, path = "/api/v1/datapoints/corrections/query", tag = "data", request_body = CorrectionQuery,
    responses((status = 200, body = CorrectionHistory), (status = 400, body = Errors)),
    security((), ("bearer" = []), ("basic" = [])))]
fn correction_history() {}

/// A note on a moment or a span (at most 31 days), on one metric or all.
#[derive(Serialize, Deserialize, ToSchema)]
#[schema(example = json!({"metric": "flow", "start": 1700000000000i64, "end": 1700003600000i64, "text": "pump P3 replaced", "labels": ["maintenance"], "tags": {"pump": "P3"}}))]
pub struct NewAnnotation {
    /// Leave out for every metric.
    pub metric: Option<String>,
    pub start: i64,
    /// Leave out for a moment.
    pub end: Option<i64>,
    /// 1 to 4,096 bytes.
    pub text: String,
    /// Up to 32 labels to filter on.
    pub labels: Option<Vec<String>>,
    /// The series it is about; empty: every series.
    pub tags: Option<std::collections::BTreeMap<String, String>>,
}

#[derive(Serialize, Deserialize, ToSchema)]
pub struct Annotation {
    /// Needed to delete it.
    pub id: String,
    /// `*` for every metric.
    pub metric: String,
    pub start: i64,
    pub end: Option<i64>,
    pub text: String,
    pub labels: Vec<String>,
    pub tags: std::collections::BTreeMap<String, String>,
    /// `admin`, `api_key:<id>` or `anonymous`.
    pub by: String,
    pub created: i64,
}

#[derive(Serialize, Deserialize, ToSchema)]
pub struct AnnotationQuery {
    /// Annotations on every metric are always included.
    pub metrics: Option<Vec<String>>,
    pub start_absolute: Option<i64>,
    /// Default now.
    pub end_absolute: Option<i64>,
    /// Only annotations carrying all of these.
    pub labels: Option<Vec<String>>,
    /// Leave out annotations about other series.
    pub tags: Option<std::collections::BTreeMap<String, String>>,
}

#[derive(Serialize, Deserialize, ToSchema)]
pub struct AnnotationList {
    pub annotations: Vec<Annotation>,
}

/// Add an annotation. Needs write access.
#[utoipa::path(post, path = "/api/v1/annotations", tag = "data", request_body = NewAnnotation,
    responses((status = 201, body = Annotation), (status = 400, body = Errors), (status = 403, body = Errors)),
    security((), ("bearer" = []), ("basic" = [])))]
fn create_annotation() {}

/// Annotations that overlap a time range, by start time.
#[utoipa::path(post, path = "/api/v1/annotations/query", tag = "data", request_body = AnnotationQuery,
    responses((status = 200, body = AnnotationList), (status = 400, body = Errors)),
    security((), ("bearer" = []), ("basic" = [])))]
fn query_annotations() {}

/// Delete an annotation. Needs write access.
#[utoipa::path(delete, path = "/api/v1/annotations/{id}", tag = "data",
    params(("id" = String, Path), ("metric" = Option<String>, Query, description = "The annotated metric; leave out for annotations on every metric")),
    responses((status = 204, description = "Deleted"), (status = 404, body = Errors), (status = 403, body = Errors)),
    security((), ("bearer" = []), ("basic" = [])))]
fn delete_annotation() {}

/// An event as it is sent. `stream`, `time` and `id` together identify it:
/// it is stored once, and the first version stays.
#[derive(Serialize, Deserialize, ToSchema)]
pub struct Event {
    /// A named group of events. May be left out when the request names one.
    pub stream: Option<String>,
    /// ISO 8601 with a time zone, or a number of **microseconds** since 1970.
    #[schema(value_type = String, example = "2026-12-29T08:30:00.125001Z")]
    pub time: String,
    /// The source's event id. Without one, an id is made from the content.
    pub id: Option<String>,
    pub category: Option<String>,
    #[serde(rename = "type")]
    pub kind: Option<String>,
    /// What the event is about, such as a tag or a machine.
    pub source: Option<String>,
    #[schema(minimum = 1, maximum = 1000)]
    pub severity: Option<u16>,
    pub message: Option<String>,
    /// A number, a text or true/false.
    pub value: Option<J>,
    pub user: Option<String>,
    pub station: Option<String>,
    /// Any other names and values.
    #[schema(value_type = Option<Object>)]
    pub attributes: Option<J>,
}

/// An event as it is returned.
#[derive(Serialize, Deserialize, ToSchema)]
pub struct SavedEvent {
    pub stream: String,
    /// ISO 8601 in UTC, to the microsecond.
    pub time: String,
    /// The same time in microseconds since 1970.
    pub time_us: i64,
    pub id: String,
    pub category: Option<String>,
    #[serde(rename = "type")]
    pub kind: Option<String>,
    pub source: Option<String>,
    pub severity: Option<u16>,
    pub message: Option<String>,
    pub value: Option<J>,
    pub user: Option<String>,
    pub station: Option<String>,
    #[schema(value_type = Option<Object>)]
    pub attributes: Option<J>,
    /// When KairoX received it.
    pub received: String,
}

#[derive(Serialize, Deserialize, ToSchema)]
pub struct SaveEvents {
    /// Stream of the events that name none.
    pub stream: Option<String>,
    /// At most 10,000.
    pub events: Vec<Event>,
}

#[derive(Serialize, Deserialize, ToSchema)]
pub struct EventsSaved {
    pub saved: u64,
    /// The events are on this server's disk until Cassandra is back.
    pub waiting: Option<bool>,
    /// The server of the cluster that has a copy of the waiting events.
    pub copied_to: Option<String>,
    /// Why no other server has a copy.
    pub not_copied: Option<String>,
}

/// Which events. A list means "any of these"; different fields must all match.
#[derive(Serialize, Deserialize, ToSchema)]
pub struct EventFilter {
    /// Left out: every stream the caller may read.
    pub streams: Option<Vec<String>>,
    /// Default: 24 hours before `to`.
    pub from: Option<String>,
    /// Default: an hour from now.
    pub to: Option<String>,
    pub sources: Option<Vec<String>>,
    /// Steps of these alarms.
    pub alarms: Option<Vec<String>>,
    pub categories: Option<Vec<String>>,
    pub types: Option<Vec<String>>,
    pub users: Option<Vec<String>>,
    pub stations: Option<Vec<String>>,
    pub severity_min: Option<u16>,
    pub severity_max: Option<u16>,
    /// Words anywhere in the message, ignoring case.
    pub text: Option<String>,
    /// Attributes that must have exactly these values.
    #[schema(value_type = Option<Object>)]
    pub attributes: Option<J>,
    /// Most events to read in this request. Default 200,000, at most 1,000,000.
    pub max_read: Option<u64>,
}

#[derive(Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum EventOrder {
    NewestFirst,
    OldestFirst,
}

#[derive(Serialize, Deserialize, ToSchema)]
pub struct EventQuery {
    pub filter: Option<EventFilter>,
    pub order: Option<EventOrder>,
    /// 1 to 10,000. Default 100.
    pub limit: Option<u64>,
    /// `next` of the answer before.
    pub after: Option<String>,
    /// Rather than fail while Cassandra can't be reached, answer with the
    /// events that wait on this server's disk.
    pub partial: Option<bool>,
}

#[derive(Serialize, Deserialize, ToSchema)]
pub struct EventPage {
    pub events: Vec<SavedEvent>,
    /// Not null: there may be more. Ask again with it as `after`.
    pub next: Option<String>,
    /// Events read, matching or not.
    pub read: u64,
    /// Events on this server's disk that Cassandra doesn't have yet. They are found too.
    pub waiting: u64,
    /// Cassandra can't be reached, so this has only the events that wait for it.
    pub partial: Option<bool>,
    /// Why it is partial.
    pub problem: Option<String>,
}

#[derive(Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum EventGroup {
    Stream,
    Source,
    Category,
    Type,
    Severity,
    User,
    Station,
}

#[derive(Serialize, Deserialize, ToSchema)]
pub struct EventCountQuery {
    pub filter: Option<EventFilter>,
    /// Count per time step.
    pub every_seconds: Option<u64>,
    pub group_by: Option<EventGroup>,
    pub after: Option<String>,
    /// Rather than fail while Cassandra can't be reached, answer with the
    /// events that wait on this server's disk.
    pub partial: Option<bool>,
}

#[derive(Serialize, Deserialize, ToSchema)]
pub struct EventBucket {
    pub time: Option<String>,
    pub group: Option<String>,
    pub count: u64,
}

#[derive(Serialize, Deserialize, ToSchema)]
pub struct EventCount {
    pub total: u64,
    pub buckets: Vec<EventBucket>,
    /// Not null: this covers only a part. Ask again with it as `after` and add up.
    pub next: Option<String>,
    pub read: u64,
    pub waiting: u64,
    /// Cassandra can't be reached, so this has only the events that wait for it.
    pub partial: Option<bool>,
    /// Why it is partial.
    pub problem: Option<String>,
}

#[derive(Serialize, Deserialize, ToSchema)]
pub struct EventStream {
    pub name: String,
    /// Null: kept for ever.
    pub retention_days: Option<u32>,
}

#[derive(Serialize, Deserialize, ToSchema)]
pub struct EventStreams {
    pub streams: Vec<EventStream>,
}

#[derive(Serialize, Deserialize, ToSchema)]
pub struct EventRetention {
    /// 1 to 36,500, or null to keep events for ever.
    pub retention_days: Option<u32>,
}

/// Save events: all of them, or none when one is wrong. Safe to repeat.
#[utoipa::path(post, path = "/api/v1/events", tag = "events", request_body = SaveEvents,
    responses((status = 200, body = EventsSaved), (status = 202, description = "On this server's disk until Cassandra is back", body = EventsSaved),
        (status = 400, body = Errors), (status = 403, body = Errors), (status = 503, description = "Not installed, or can't save now: try again", body = Errors)),
    security((), ("bearer" = []), ("basic" = [])))]
fn save_events() {}

/// Search events, a page at a time.
#[utoipa::path(post, path = "/api/v1/events/query", tag = "events", request_body = EventQuery,
    responses((status = 200, body = EventPage), (status = 400, body = Errors), (status = 403, body = Errors), (status = 503, body = Errors)),
    security((), ("bearer" = []), ("basic" = [])))]
fn query_events() {}

/// Count events, in total or per time step and group.
#[utoipa::path(post, path = "/api/v1/events/count", tag = "events", request_body = EventCountQuery,
    responses((status = 200, body = EventCount), (status = 400, body = Errors), (status = 403, body = Errors), (status = 503, body = Errors)),
    security((), ("bearer" = []), ("basic" = [])))]
fn count_events() {}

/// The event streams the caller may read.
#[utoipa::path(get, path = "/api/v1/events/streams", tag = "events",
    responses((status = 200, body = EventStreams), (status = 503, body = Errors)),
    security((), ("bearer" = []), ("basic" = [])))]
fn event_streams() {}

/// Set how long a stream's events are kept. Administrators only.
#[utoipa::path(put, path = "/api/v1/events/streams/{stream}", tag = "events", params(("stream" = String, Path)),
    request_body = EventRetention,
    responses((status = 200, body = EventStream), (status = 400, body = Errors), (status = 403, body = Errors), (status = 503, body = Errors)),
    security((), ("bearer" = []), ("basic" = [])))]
fn set_event_stream() {}

/// One step of an alarm. Give `action`, `state` or both.
#[derive(Serialize, Deserialize, ToSchema)]
pub struct AlarmStep {
    /// May be left out when the request names one.
    pub stream: Option<String>,
    /// The alarm's own id, the same in every step.
    #[schema(example = "TIC101.HighHigh")]
    pub alarm: String,
    /// An earlier occurrence that still waits for an operator while the
    /// alarm is raised again.
    pub branch: Option<String>,
    /// ISO 8601 with a time zone, or a number of **microseconds** since 1970.
    #[schema(value_type = String, example = "2026-12-30T08:30:00Z")]
    pub time: String,
    /// The sender's id of the step.
    pub id: Option<String>,
    pub action: Option<AlarmAction>,
    pub state: Option<AlarmState>,
    /// `false` with `raised`: nobody will acknowledge it, so it closes when it clears.
    pub needs_ack: Option<bool>,
    pub name: Option<String>,
    pub source: Option<String>,
    #[serde(rename = "type")]
    pub kind: Option<String>,
    #[schema(minimum = 1, maximum = 1000)]
    pub severity: Option<u16>,
    pub message: Option<String>,
    /// The reading that raised it.
    pub value: Option<J>,
    pub limit: Option<J>,
    pub unit: Option<String>,
    /// Who did the step.
    pub user: Option<String>,
    pub station: Option<String>,
    pub comment: Option<String>,
    /// Any other names and values.
    #[schema(value_type = Option<Object>)]
    pub attributes: Option<J>,
}

#[derive(Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum AlarmAction {
    Raised,
    Acknowledged,
    Confirmed,
    Cleared,
    Shelved,
    Unshelved,
    Suppressed,
    Unsuppressed,
    OutOfService,
    InService,
    Enabled,
    Disabled,
    /// Another severity, message or value.
    Changed,
    Commented,
    /// The sender no longer sees it: it ended, nobody knows when.
    Lost,
}

/// Null means unknown. What is left out stays as it was.
#[derive(Serialize, Deserialize, ToSchema)]
pub struct AlarmState {
    pub active: Option<bool>,
    pub acknowledged: Option<bool>,
    pub confirmed: Option<bool>,
    pub shelved: Option<bool>,
    pub suppressed: Option<bool>,
    pub out_of_service: Option<bool>,
    pub enabled: Option<bool>,
    /// Whether it still needs attention. Left out: while it is active or not acknowledged.
    pub open: Option<bool>,
    pub active_since: Option<String>,
}

#[derive(Serialize, Deserialize, ToSchema)]
pub struct SaveAlarms {
    /// Stream of the alarms that name none.
    pub stream: Option<String>,
    /// At most 10,000.
    pub alarms: Vec<AlarmStep>,
}

/// Which open alarms. A list means "any of these"; different fields must all match.
#[derive(Serialize, Deserialize, ToSchema)]
pub struct OpenAlarmFilter {
    /// Left out: every stream the caller may read.
    pub streams: Option<Vec<String>>,
    pub alarms: Option<Vec<String>>,
    pub sources: Option<Vec<String>>,
    pub types: Option<Vec<String>>,
    pub severity_min: Option<u16>,
    pub severity_max: Option<u16>,
    /// Such as `{"acknowledged": false}`.
    #[schema(value_type = Option<Object>)]
    pub state: Option<J>,
}

#[derive(Serialize, Deserialize, ToSchema)]
pub struct OpenAlarmQuery {
    pub filter: Option<OpenAlarmFilter>,
    /// 1 to 10,000. Default 1,000.
    pub limit: Option<u64>,
    /// Rather than fail while Cassandra can't be reached, answer with the
    /// events that wait on this server's disk.
    pub partial: Option<bool>,
}

/// An alarm as it stands now.
#[derive(Serialize, Deserialize, ToSchema)]
pub struct OpenAlarm {
    pub stream: String,
    pub alarm: String,
    pub branch: String,
    pub open: bool,
    /// When anything about it last changed.
    pub changed: String,
    pub active: Option<bool>,
    pub acknowledged: Option<bool>,
    pub confirmed: Option<bool>,
    pub shelved: Option<bool>,
    pub suppressed: Option<bool>,
    pub out_of_service: Option<bool>,
    pub enabled: Option<bool>,
    /// Null: nobody reported the start.
    pub active_since: Option<String>,
    pub acknowledged_at: Option<String>,
    pub acknowledged_by: Option<String>,
    /// The last action.
    pub action: Option<AlarmAction>,
    pub name: Option<String>,
    pub source: Option<String>,
    #[serde(rename = "type")]
    pub kind: Option<String>,
    pub severity: Option<u16>,
    pub message: Option<String>,
    pub value: Option<J>,
    pub limit: Option<J>,
    pub unit: Option<String>,
    pub comment: Option<String>,
    #[schema(value_type = Option<Object>)]
    pub attributes: Option<J>,
}

#[derive(Serialize, Deserialize, ToSchema)]
pub struct OpenAlarms {
    /// The most severe first, then the last changed.
    pub alarms: Vec<OpenAlarm>,
    /// All that match, also beyond the limit.
    pub total: u64,
    /// Steps on this server's disk that Cassandra doesn't have yet. They count too.
    pub waiting: u64,
    /// Cassandra can't be reached, so this has only the events that wait for it.
    pub partial: Option<bool>,
    /// Why it is partial.
    pub problem: Option<String>,
}

/// A step as it is returned.
#[derive(Serialize, Deserialize, ToSchema)]
pub struct SavedAlarmStep {
    pub stream: String,
    pub alarm: String,
    pub branch: Option<String>,
    pub time: String,
    pub time_us: i64,
    pub id: Option<String>,
    pub action: Option<AlarmAction>,
    pub state: Option<AlarmState>,
    pub name: Option<String>,
    pub source: Option<String>,
    #[serde(rename = "type")]
    pub kind: Option<String>,
    pub severity: Option<u16>,
    pub message: Option<String>,
    pub value: Option<J>,
    pub limit: Option<J>,
    pub unit: Option<String>,
    pub user: Option<String>,
    pub station: Option<String>,
    pub comment: Option<String>,
    #[schema(value_type = Option<Object>)]
    pub attributes: Option<J>,
    pub received: String,
}

#[derive(Serialize, Deserialize, ToSchema)]
pub struct AlarmPage {
    pub alarms: Vec<SavedAlarmStep>,
    /// Not null: there may be more. Ask again with it as `after`.
    pub next: Option<String>,
    pub read: u64,
    pub waiting: u64,
    /// Cassandra can't be reached, so this has only the events that wait for it.
    pub partial: Option<bool>,
    /// Why it is partial.
    pub problem: Option<String>,
}

#[derive(Serialize, Deserialize, ToSchema)]
pub struct AlarmHistoryQuery {
    pub stream: String,
    pub alarm: String,
    /// Default: 30 days before `to`.
    pub from: Option<String>,
    pub to: Option<String>,
    /// Rather than fail while Cassandra can't be reached, answer with the
    /// events that wait on this server's disk.
    pub partial: Option<bool>,
}

/// One time the alarm was active.
#[derive(Serialize, Deserialize, ToSchema)]
pub struct AlarmOccurrence {
    pub branch: String,
    /// Null: it was active before the first step we have.
    pub raised: Option<String>,
    pub acknowledged: Option<String>,
    pub acknowledged_by: String,
    pub cleared: Option<String>,
    /// When its sender no longer saw it.
    pub lost: Option<String>,
    pub seconds_to_acknowledge: Option<f64>,
    pub seconds_active: Option<f64>,
}

#[derive(Serialize, Deserialize, ToSchema)]
pub struct AlarmHistory {
    /// Oldest first.
    pub occurrences: Vec<AlarmOccurrence>,
    /// Newest first.
    pub steps: Vec<SavedAlarmStep>,
    /// False: more than 10,000 steps, and the oldest are left out.
    pub complete: bool,
    pub waiting: u64,
    /// Cassandra can't be reached, so this has only the events that wait for it.
    pub partial: Option<bool>,
    /// Why it is partial.
    pub problem: Option<String>,
}

/// Save steps of alarms: all of them, or none when one is wrong. Safe to repeat.
#[utoipa::path(post, path = "/api/v1/alarms", tag = "alarms", request_body = SaveAlarms,
    responses((status = 200, body = EventsSaved), (status = 202, description = "On this server's disk until Cassandra is back", body = EventsSaved),
        (status = 400, body = Errors), (status = 403, body = Errors), (status = 503, description = "Not installed, or can't save now: try again", body = Errors)),
    security((), ("bearer" = []), ("basic" = [])))]
fn save_alarms() {}

/// The alarms that are open now: active, or not acknowledged yet.
#[utoipa::path(post, path = "/api/v1/alarms/active", tag = "alarms", request_body = OpenAlarmQuery,
    responses((status = 200, body = OpenAlarms), (status = 400, body = Errors), (status = 403, body = Errors), (status = 503, body = Errors)),
    security((), ("bearer" = []), ("basic" = [])))]
fn active_alarms() {}

/// Search the steps of alarms, a page at a time. The filter is that of events, and may name `alarms`.
#[utoipa::path(post, path = "/api/v1/alarms/query", tag = "alarms", request_body = EventQuery,
    responses((status = 200, body = AlarmPage), (status = 400, body = Errors), (status = 403, body = Errors), (status = 503, body = Errors)),
    security((), ("bearer" = []), ("basic" = [])))]
fn query_alarms() {}

/// One alarm: each time it was active, how long, who acknowledged it, and every step.
#[utoipa::path(post, path = "/api/v1/alarms/history", tag = "alarms", request_body = AlarmHistoryQuery,
    responses((status = 200, body = AlarmHistory), (status = 400, body = Errors), (status = 403, body = Errors), (status = 503, body = Errors)),
    security((), ("bearer" = []), ("basic" = [])))]
fn alarm_history() {}

/// Delete the points a query matches (aggregators, group_by and limit are ignored).
#[utoipa::path(post, path = "/api/v1/datapoints/delete", tag = "data", request_body = QueryRequest,
    responses((status = 204, description = "Deleted"), (status = 400, body = Errors)),
    security((), ("bearer" = []), ("basic" = [])))]
fn delete_points() {}

/// Delete a metric with all its series and points.
#[utoipa::path(delete, path = "/api/v1/metric/{name}", tag = "data",
    params(("name" = String, Path, description = "Metric name")),
    responses((status = 204, description = "Deleted")),
    security((), ("bearer" = []), ("basic" = [])))]
fn delete_metric() {}

/// Metric names, sorted.
#[utoipa::path(get, path = "/api/v1/metricnames", tag = "metadata",
    params(("prefix" = Option<String>, Query, description = "Only names starting with this")),
    responses((status = 200, body = Results)),
    security((), ("bearer" = []), ("basic" = [])))]
fn metric_names() {}

/// Every tag name, sorted.
#[utoipa::path(get, path = "/api/v1/tagnames", tag = "metadata", responses((status = 200, body = Results)),
    security((), ("bearer" = []), ("basic" = [])))]
fn tag_names() {}

/// Every tag value, sorted.
#[utoipa::path(get, path = "/api/v1/tagvalues", tag = "metadata", responses((status = 200, body = Results)),
    security((), ("bearer" = []), ("basic" = [])))]
fn tag_values() {}

/// Service keys of a metadata service, sorted.
#[utoipa::path(get, path = "/api/v1/metadata/{service}", tag = "metadata", params(("service" = String, Path)),
    responses((status = 200, body = Results)), security((), ("bearer" = []), ("basic" = [])))]
fn meta_service_keys() {}

/// Keys under a service key, sorted.
#[utoipa::path(get, path = "/api/v1/metadata/{service}/{serviceKey}", tag = "metadata",
    params(("service" = String, Path), ("serviceKey" = String, Path),
        ("startsWith" = Option<String>, Query, description = "Only keys starting with this")),
    responses((status = 200, body = Results)), security((), ("bearer" = []), ("basic" = [])))]
fn meta_keys() {}

/// A metadata value, as text.
#[utoipa::path(get, path = "/api/v1/metadata/{service}/{serviceKey}/{key}", tag = "metadata",
    params(("service" = String, Path), ("serviceKey" = String, Path), ("key" = String, Path)),
    responses((status = 200, content_type = "text/plain", body = String), (status = 404, description = "No such key", body = Errors)),
    security((), ("bearer" = []), ("basic" = [])))]
fn meta_get() {}

/// Set a metadata value (the body, as text; at most 1 MiB). Needs write
/// access; services starting with `_` need admin.
#[utoipa::path(post, path = "/api/v1/metadata/{service}/{serviceKey}/{key}", tag = "metadata",
    params(("service" = String, Path), ("serviceKey" = String, Path), ("key" = String, Path)),
    request_body(content = String, content_type = "text/plain"),
    responses((status = 204, description = "Stored"), (status = 400, body = Errors)),
    security((), ("bearer" = []), ("basic" = [])))]
fn meta_put() {}

/// Delete a metadata value.
#[utoipa::path(delete, path = "/api/v1/metadata/{service}/{serviceKey}/{key}", tag = "metadata",
    params(("service" = String, Path), ("serviceKey" = String, Path), ("key" = String, Path)),
    responses((status = 204, description = "Deleted")), security((), ("bearer" = []), ("basic" = [])))]
fn meta_delete() {}

/// Supported aggregators and groupers with their parameters (KairosDB layout).
#[utoipa::path(get, path = "/api/v1/features", tag = "metadata",
    responses((status = 200, body = Vec<Object>)), security((), ("bearer" = []), ("basic" = [])))]
fn features() {}

/// One feature's list: `aggregators` or `group_by`.
#[utoipa::path(get, path = "/api/v1/features/{name}", tag = "metadata", params(("name" = String, Path)),
    responses((status = 200, body = Vec<Object>), (status = 404, body = Errors)),
    security((), ("bearer" = []), ("basic" = [])))]
fn feature() {}

/// Server version. No credentials needed.
#[utoipa::path(get, path = "/api/v1/version", tag = "metadata", responses((status = 200, body = Version)))]
fn version() {}

/// 204 when storage accepts reads and writes. No credentials needed.
#[utoipa::path(get, path = "/api/v1/health/check", tag = "metadata",
    responses((status = 204, description = "Healthy"), (status = 503, description = "Storage unavailable")))]
fn health_check() {}

/// Status lines, including the WAL backlog. No credentials needed.
#[utoipa::path(get, path = "/api/v1/health/status", tag = "metadata", responses((status = 200, body = Vec<String>)))]
fn health_status() {}

/// Load history for the web UI's Overview page (KairoX extension; needs a
/// signed-in user or an API key in every access mode): ingest and
/// query rates and host CPU and memory every 10 seconds, kept in memory for 7
/// days since the node started, averaged into at most 120 buckets.
#[utoipa::path(get, path = "/api/v1/stats", tag = "metadata",
    params(("range" = Option<String>, Query, description = "How far back: 15m, 1h, 6h, 24h or 7d (default 1h)")),
    responses(
        (status = 200, description = "Host resources now and the load history", body = Object, example = json!({
            "interval_secs": 10,
            "host": {"cpus": 8, "usable_cpus": 8, "cpu": 12.5, "memory_used": 3_000_000_000_u64, "memory_total": 8_000_000_000_u64,
                "disk_used": 17_000_000_000_u64, "disk_total": 28_000_000_000_u64, "uptime_secs": 86400},
            "samples": [{"t": 1_796_918_400_000_i64, "ingest": 1200.0, "queries": 0.5, "latency_ms": 40.0, "cpu": 12.5, "memory": 37.5}]
        })),
        (status = 400, description = "Bad range", body = Errors),
        (status = 401, description = "Not signed in: needed in every access mode", body = Errors)
    ), security(("bearer" = []), ("basic" = [])))]
fn stats() {}

/// Prometheus metrics (text format 0.0.4).
#[utoipa::path(get, path = "/metrics", tag = "metadata",
    responses((status = 200, content_type = "text/plain", body = String)),
    security((), ("bearer" = []), ("basic" = [])))]
fn metrics() {}

/// Access mode, whether setup is needed, and who the caller is.
#[utoipa::path(get, path = "/api/v1/auth/status", tag = "security", responses((status = 200, body = AuthStatus)))]
fn auth_status() {}

/// Set the admin password with the setup token from the log (first start only).
#[utoipa::path(post, path = "/api/v1/auth/setup", tag = "security", request_body = Setup,
    responses((status = 204, description = "Password set; a session cookie is returned"), (status = 400, body = Errors), (status = 403, body = Errors)))]
fn auth_setup() {}

/// Sign in as admin or a local user; returns the `kairox_session` cookie.
#[utoipa::path(post, path = "/api/v1/auth/login", tag = "security", request_body = Login,
    responses((status = 204, description = "Logged in"), (status = 401, body = Errors)))]
fn auth_login() {}

/// End the session.
#[utoipa::path(post, path = "/api/v1/auth/logout", tag = "security", responses((status = 204, description = "Logged out")))]
fn auth_logout() {}

/// Change your own password (admin or a local user); ends your other sessions.
#[utoipa::path(post, path = "/api/v1/auth/password", tag = "security", request_body = PasswordChange,
    responses((status = 204, description = "Changed"), (status = 400, body = Errors), (status = 403, body = Errors)),
    security(("basic" = [])))]
fn auth_password() {}

/// API keys (admin only).
#[utoipa::path(get, path = "/api/v1/apikeys", tag = "security", responses((status = 200, body = KeyList)),
    security(("basic" = [])))]
fn list_keys() {}

/// Create an API key; the secret is shown once.
#[utoipa::path(post, path = "/api/v1/apikeys", tag = "security", request_body = NewKey,
    responses((status = 201, body = CreatedKey), (status = 400, body = Errors)), security(("basic" = [])))]
fn create_key() {}

/// Rename an API key or change its expiry.
#[utoipa::path(patch, path = "/api/v1/apikeys/{id}", tag = "security", request_body = KeyUpdate,
    params(("id" = String, Path, description = "Key id")),
    responses((status = 200, body = UpdatedKey), (status = 400, body = Errors), (status = 404, body = Errors)),
    security(("basic" = [])))]
fn update_key() {}

/// Accounts locked now after failed sign-ins or signatures (admin only).
#[utoipa::path(get, path = "/api/v1/lockouts", tag = "security", responses((status = 200, body = LockoutList)),
    security(("basic" = [])))]
fn list_lockouts() {}

/// Unlock an account (also `admin`).
#[utoipa::path(delete, path = "/api/v1/lockouts/{name}", tag = "security",
    params(("name" = String, Path, description = "Account name")),
    responses((status = 204, description = "Unlocked"), (status = 404, body = Errors)), security(("basic" = [])))]
fn unlock_account() {}

/// Revoke an API key.
#[utoipa::path(delete, path = "/api/v1/apikeys/{id}", tag = "security",
    params(("id" = String, Path, description = "Key id")),
    responses((status = 204, description = "Revoked"), (status = 404, body = Errors)), security(("basic" = [])))]
fn revoke_key() {}

/// Local users (administrators only).
#[utoipa::path(get, path = "/api/v1/users", tag = "security", responses((status = 200, body = UserList)),
    security(("basic" = [])))]
fn list_users() {}

/// Create a local user.
#[utoipa::path(post, path = "/api/v1/users", tag = "security", request_body = NewUser,
    responses((status = 201, body = User), (status = 400, body = Errors)), security(("basic" = [])))]
fn create_user() {}

/// One user.
#[utoipa::path(get, path = "/api/v1/users/{name}", tag = "security", params(("name" = String, Path)),
    responses((status = 200, body = User), (status = 404, body = Errors)), security(("basic" = [])))]
fn get_user() {}

/// Change a user: reset the password, groups, administrator, disabled.
#[utoipa::path(put, path = "/api/v1/users/{name}", tag = "security", params(("name" = String, Path)),
    request_body = UserUpdate,
    responses((status = 200, body = User), (status = 400, body = Errors), (status = 404, body = Errors)),
    security(("basic" = [])))]
fn update_user() {}

/// Delete a user and its rules.
#[utoipa::path(delete, path = "/api/v1/users/{name}", tag = "security", params(("name" = String, Path)),
    responses((status = 204, description = "Deleted"), (status = 404, body = Errors)), security(("basic" = [])))]
fn delete_user() {}

/// Groups with their members.
#[utoipa::path(get, path = "/api/v1/groups", tag = "security", responses((status = 200, body = GroupList)),
    security(("basic" = [])))]
fn list_groups() {}

/// Create a group.
#[utoipa::path(post, path = "/api/v1/groups", tag = "security", request_body = NewGroup,
    responses((status = 201, body = Group), (status = 400, body = Errors)), security(("basic" = [])))]
fn create_group() {}

/// Change a group's description.
#[utoipa::path(put, path = "/api/v1/groups/{name}", tag = "security", params(("name" = String, Path)),
    request_body = GroupUpdate,
    responses((status = 200, body = Group), (status = 404, body = Errors)), security(("basic" = [])))]
fn update_group() {}

/// Delete a group, its rules and its memberships.
#[utoipa::path(delete, path = "/api/v1/groups/{name}", tag = "security", params(("name" = String, Path)),
    responses((status = 204, description = "Deleted"), (status = 404, body = Errors)), security(("basic" = [])))]
fn delete_group() {}

/// Metric access rules.
#[utoipa::path(get, path = "/api/v1/acl", tag = "security", responses((status = 200, body = RuleList)),
    security(("basic" = [])))]
fn list_rules() {}

/// Grant a user or group read and/or write on metrics matching a pattern.
#[utoipa::path(post, path = "/api/v1/acl", tag = "security", request_body = NewRule,
    responses((status = 201, body = AclRule), (status = 400, body = Errors)), security(("basic" = [])))]
fn create_rule() {}

/// Delete a rule.
#[utoipa::path(delete, path = "/api/v1/acl/{id}", tag = "security", params(("id" = String, Path)),
    responses((status = 204, description = "Deleted"), (status = 404, body = Errors)), security(("basic" = [])))]
fn delete_rule() {}

/// What a user, API key or anonymous client may do with one metric, and why.
#[utoipa::path(post, path = "/api/v1/acl/check", tag = "security", request_body = AccessCheck,
    responses((status = 200, body = AccessCheckResult), (status = 404, body = Errors)), security(("basic" = [])))]
fn check_access() {}

/// Per-user, per-group and per-API-key limits. A user's limit is its own
/// value, else the most generous of its groups' values; the built-in admin
/// is never limited.
#[utoipa::path(get, path = "/api/v1/limits", tag = "security", responses((status = 200, body = LimitList)),
    security(("basic" = [])))]
fn list_limits() {}

/// Set the limits of a user, group (`kind` `group`) or API key (`api_key`,
/// by id). All values null removes them (204).
#[utoipa::path(put, path = "/api/v1/limits/{kind}/{name}", tag = "security", request_body = LimitValues,
    params(("kind" = String, Path, description = "user, group or api_key"), ("name" = String, Path)),
    responses((status = 200, body = LimitRecord), (status = 204), (status = 400, body = Errors), (status = 404, body = Errors)),
    security(("basic" = [])))]
fn set_limits() {}

/// Client-certificate login: mode, trusted CA, mappings.
#[utoipa::path(get, path = "/api/v1/certauth", tag = "security", responses((status = 200, body = CertAuthView)),
    security(("basic" = [])))]
fn get_certauth() {}

/// Change the mode and/or upload the CA (PEM) client certificates must chain
/// to. The HTTPS listener of every node applies it within seconds.
#[utoipa::path(put, path = "/api/v1/certauth", tag = "security", request_body = CertAuthUpdate,
    responses((status = 200, body = CertAuthView), (status = 400, body = Errors)), security(("basic" = [])))]
fn update_certauth() {}

/// Map certificates (by subject, alternative name or fingerprint) to a user
/// or an API key.
#[utoipa::path(post, path = "/api/v1/certauth/mappings", tag = "security", request_body = NewCertMapping,
    responses((status = 201, body = CertMapping), (status = 400, body = Errors)), security(("basic" = [])))]
fn create_cert_mapping() {}

#[utoipa::path(delete, path = "/api/v1/certauth/mappings/{id}", tag = "security", params(("id" = String, Path)),
    responses((status = 204, description = "Deleted"), (status = 404, body = Errors)), security(("basic" = [])))]
fn delete_cert_mapping() {}

/// What a certificate (PEM) says, whether the uploaded CA trusts it and whom
/// it signs in as.
#[utoipa::path(post, path = "/api/v1/certauth/inspect", tag = "security", request_body = CertInspect,
    responses((status = 200, body = CertInspectResult), (status = 400, body = Errors)), security(("basic" = [])))]
fn inspect_certificate() {}

/// Audit events, newest first (administrators only). Defaults: the last 7
/// days, 500 events (at most 5000).
#[utoipa::path(get, path = "/api/v1/audit", tag = "security",
    params(
        ("from" = Option<i64>, Query, description = "Milliseconds since the epoch"),
        ("to" = Option<i64>, Query, description = "Milliseconds since the epoch; default now"),
        ("limit" = Option<usize>, Query),
        ("actor" = Option<String>, Query, description = "Exact actor, e.g. user:bob"),
        ("action" = Option<String>, Query, description = "Action prefix, e.g. user. or auth.login"),
        ("outcome" = Option<AuditOutcome>, Query)
    ),
    responses((status = 200, body = AuditList), (status = 400, body = Errors)), security(("basic" = [])))]
fn audit_log() {}

/// Your jobs, newest first (an admin sees every job). Job endpoints need a
/// signed-in user or an API key in every access mode.
#[utoipa::path(get, path = "/api/v1/jobs", tag = "jobs", responses((status = 200, body = JobList)),
    security(("bearer" = []), ("basic" = [])))]
fn list_jobs() {}

/// Start an export, an import from job storage, or a configuration backup.
#[utoipa::path(post, path = "/api/v1/jobs", tag = "jobs", request_body = NewJob,
    responses((status = 202, body = Job), (status = 400, body = Errors), (status = 403, body = Errors)),
    security(("bearer" = []), ("basic" = [])))]
fn submit_job() {}

/// Upload a file and import it (needs write access). The body is the file.
/// An encrypted file (from an encrypted export) needs its passphrase in the
/// `X-Passphrase` header; a missing or wrong one gives 400.
#[utoipa::path(post, path = "/api/v1/jobs/import", tag = "jobs",
    params(
        ("X-Passphrase" = Option<String>, Header, description = "Passphrase of an encrypted file"),
        ("format" = Option<ImportFormat>, Query, description = "Default auto"),
        ("dry_run" = Option<bool>, Query, description = "Check only, write nothing"),
        ("file_name" = Option<String>, Query, description = "Shown on the job")
    ),
    request_body(content = Vec<u8>, content_type = "application/octet-stream"),
    responses((status = 202, body = Job), (status = 400, body = Errors), (status = 403, body = Errors)),
    security(("bearer" = []), ("basic" = [])))]
fn import_job() {}

/// Upload a database snapshot file (`.kxsnap`, e.g. from another
/// installation; admin). Its header is checked at once (400 if it is not a
/// KairoX snapshot); a `db_snapshot` job then reads it completely and,
/// once it passes, lists it for restore. Larger than
/// `jobs.snapshot_upload_max_gb`: 413.
#[utoipa::path(post, path = "/api/v1/jobs/snapshots/upload", tag = "jobs",
    params(
        ("file_name" = Option<String>, Query, description = "Shown on the snapshot"),
        ("keep_days" = Option<u32>, Query, description = "Days to keep it; default 30, 0 until deleted")
    ),
    request_body(content = Vec<u8>, content_type = "application/octet-stream"),
    responses((status = 202, body = Job), (status = 400, body = Errors), (status = 403, body = Errors), (status = 413, body = Errors)),
    security(("bearer" = []), ("basic" = [])))]
fn upload_snapshot() {}

/// One job.
#[utoipa::path(get, path = "/api/v1/jobs/{id}", tag = "jobs", params(("id" = String, Path)),
    responses((status = 200, body = Job), (status = 404, body = Errors)),
    security(("bearer" = []), ("basic" = [])))]
fn get_job() {}

/// Stop a queued or running job.
#[utoipa::path(post, path = "/api/v1/jobs/{id}/cancel", tag = "jobs", params(("id" = String, Path)),
    responses((status = 204, description = "Cancelling"), (status = 409, body = Errors), (status = 404, body = Errors)),
    security(("bearer" = []), ("basic" = [])))]
fn cancel_job() {}

/// Cancel if needed and delete the job with its files.
#[utoipa::path(delete, path = "/api/v1/jobs/{id}", tag = "jobs", params(("id" = String, Path)),
    responses((status = 204, description = "Deleted"), (status = 404, body = Errors)),
    security(("bearer" = []), ("basic" = [])))]
fn delete_job() {}

/// Download a file of a finished job. In a cluster without job storage, a
/// file on another server's disk is fetched from that server; 503 names it
/// when it is down.
#[utoipa::path(get, path = "/api/v1/jobs/{id}/files/{name}", tag = "jobs",
    params(("id" = String, Path), ("name" = String, Path)),
    responses((status = 200, content_type = "application/octet-stream", body = Vec<u8>), (status = 404, body = Errors),
        (status = 503, body = Errors)),
    security(("bearer" = []), ("basic" = [])))]
fn job_file() {}

/// Check the job storage location (admin): write, read back and delete a
/// small test file. `ok` is false with a plain-words `message` when it fails.
#[utoipa::path(get, path = "/api/v1/jobs/storage/test", tag = "jobs",
    responses((status = 200, body = StorageTest), (status = 403, body = Errors)),
    security(("basic" = [])))]
fn test_job_storage() {}

/// Repeating exports and backups (admin).
#[utoipa::path(get, path = "/api/v1/schedules", tag = "jobs", responses((status = 200, body = ScheduleList)),
    security(("basic" = [])))]
fn list_schedules() {}

/// Create a schedule (admin). Missed runs while the node is down are skipped.
#[utoipa::path(post, path = "/api/v1/schedules", tag = "jobs", request_body = NewSchedule,
    responses((status = 201, body = Schedule), (status = 400, body = Errors), (status = 403, body = Errors)),
    security(("basic" = [])))]
fn create_schedule() {}

/// Pause or resume a schedule (admin).
#[utoipa::path(patch, path = "/api/v1/schedules/{id}", tag = "jobs", params(("id" = String, Path)),
    request_body = ScheduleUpdate,
    responses((status = 200, body = Schedule), (status = 400, body = Errors), (status = 404, body = Errors)),
    security(("basic" = [])))]
fn update_schedule() {}

/// Delete a schedule; the jobs it started stay (admin).
#[utoipa::path(delete, path = "/api/v1/schedules/{id}", tag = "jobs", params(("id" = String, Path)),
    responses((status = 204, description = "Deleted"), (status = 404, body = Errors)), security(("basic" = [])))]
fn delete_schedule() {}

/// Start a schedule's job now (admin).
#[utoipa::path(post, path = "/api/v1/schedules/{id}/run", tag = "jobs", params(("id" = String, Path)),
    responses((status = 202, body = Job), (status = 404, body = Errors)), security(("basic" = [])))]
fn run_schedule() {}

/// Preview or apply a configuration backup (admin).
#[utoipa::path(post, path = "/api/v1/config/restore", tag = "jobs", request_body = RestoreRequest,
    responses((status = 200, body = RestoreReport), (status = 400, body = Errors), (status = 403, body = Errors)),
    security(("basic" = [])))]
fn config_restore() {}

/// Every roll-up task.
#[utoipa::path(get, path = "/api/v1/rollups", tag = "rollups",
    responses((status = 200, body = Vec<RollupTask>)), security((), ("bearer" = []), ("basic" = [])))]
fn list_rollups() {}

/// Create a roll-up task (admin).
#[utoipa::path(post, path = "/api/v1/rollups", tag = "rollups", request_body = RollupTask,
    responses((status = 200, body = RollupCreated), (status = 400, body = Errors)), security(("basic" = [])))]
fn create_rollup() {}

/// One roll-up task.
#[utoipa::path(get, path = "/api/v1/rollups/{id}", tag = "rollups", params(("id" = String, Path)),
    responses((status = 200, body = RollupTask), (status = 404, body = Errors)),
    security((), ("bearer" = []), ("basic" = [])))]
fn get_rollup() {}

/// Replace a roll-up task; it keeps its id and starts again from its query's start (admin).
#[utoipa::path(put, path = "/api/v1/rollups/{id}", tag = "rollups", params(("id" = String, Path)),
    request_body = RollupTask,
    responses((status = 200, body = RollupCreated), (status = 400, body = Errors), (status = 404, body = Errors)),
    security(("basic" = [])))]
fn update_rollup() {}

/// Delete a roll-up task; data it wrote stays (admin).
#[utoipa::path(delete, path = "/api/v1/rollups/{id}", tag = "rollups", params(("id" = String, Path)),
    responses((status = 204, description = "Deleted"), (status = 404, body = Errors)), security(("basic" = [])))]
fn delete_rollup() {}

/// What the last run of a task did.
#[utoipa::path(get, path = "/api/v1/rollups/status/{id}", tag = "rollups", params(("id" = String, Path)),
    responses((status = 200, body = RollupStatus), (status = 404, body = Errors)),
    security((), ("bearer" = []), ("basic" = [])))]
fn rollup_status() {}

/// Run a task now (admin, KairoX extension).
#[utoipa::path(post, path = "/api/v1/rollups/{id}/run", tag = "rollups", params(("id" = String, Path)),
    responses((status = 200, body = RollupStatus), (status = 404, body = Errors)), security(("basic" = [])))]
fn run_rollup() {}

// ---- settings --------------------------------------------------------------

/// A group of settings (one sub-page of the Settings page).
#[derive(Serialize, Deserialize, ToSchema)]
pub struct SettingSection {
    pub id: String,
    pub title: String,
    pub help: String,
    /// Buttons for the section (run with `POST /api/v1/settings/actions/{id}`).
    pub actions: Vec<SettingAction>,
}

/// A section button, e.g. "Test connection".
#[derive(Serialize, Deserialize, ToSchema)]
pub struct SettingAction {
    pub id: String,
    pub label: String,
    pub help: String,
}

/// One allowed value of a `choice` setting.
#[derive(Serialize, Deserialize, ToSchema)]
pub struct SettingChoice {
    pub value: String,
    pub label: String,
    pub help: String,
}

#[derive(Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum SettingType {
    Bool,
    Integer,
    Text,
    /// Several lines of text (a notice).
    Paragraph,
    Path,
    Address,
    Choice,
    List,
    Map,
    Options,
}

#[derive(Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum SettingSource {
    Default,
    File,
    Ui,
    /// Saved cluster-wide (the security policy): the same on every server.
    Cluster,
    Env,
}

/// One setting: its description and current value.
#[derive(Serialize, Deserialize, ToSchema)]
pub struct SettingEntry {
    /// Dotted key as in kairox.toml, e.g. `http.listen`.
    pub key: String,
    /// Id of its section.
    pub section: String,
    pub label: String,
    pub help: String,
    #[serde(rename = "type")]
    pub kind: SettingType,
    /// `integer` only.
    pub min: Option<i64>,
    /// `integer` only.
    pub max: Option<i64>,
    /// `choice` only.
    pub options: Option<Vec<SettingChoice>>,
    /// `options` only: the usual names.
    pub suggested: Option<Vec<String>>,
    /// `options` only: names whose values are never sent back (null; send null to keep them).
    pub secret_keys: Option<Vec<String>>,
    /// Built-in default; null when unset by default.
    pub default: J,
    pub default_text: Option<String>,
    pub unit: Option<String>,
    pub optional: bool,
    /// A change applies only after a restart.
    pub restart: bool,
    /// The value is never sent back (see `is_set`).
    pub secret: bool,
    /// Change it in the config file only.
    pub read_only: bool,
    /// Environment variable that overrides it.
    pub env: Option<String>,
    pub placeholder: Option<String>,
    pub advanced: bool,
    /// Value in effect (null for secrets and unset values).
    pub value: J,
    pub source: SettingSource,
    /// Differs from the default.
    pub modified: bool,
    pub is_set: bool,
    /// Changed since start; needs a restart.
    pub pending_restart: bool,
    /// Value in the config file, if any (null for secrets).
    pub file_value: Option<J>,
    /// Applies to every server of the cluster (kept in the shared security store).
    #[serde(default)]
    pub cluster_wide: bool,
}

#[derive(Serialize, Deserialize, ToSchema)]
pub struct SettingsView {
    pub sections: Vec<SettingSection>,
    pub settings: Vec<SettingEntry>,
    pub restart_required: bool,
    /// Where changes made here are saved (`<data_dir>/settings.json`).
    pub overrides_file: String,
    pub config_file: Option<String>,
    /// Keys the last change applied at once.
    pub applied: Option<Vec<String>>,
}

/// New values by key; null unsets an optional setting.
#[derive(Serialize, Deserialize, ToSchema)]
#[schema(example = json!({"values": {"http.query_queue_timeout_secs": 20}}))]
pub struct SettingsChange {
    pub values: std::collections::BTreeMap<String, J>,
}

#[derive(Serialize, Deserialize, ToSchema)]
#[schema(example = json!({"keys": ["http.query_queue_timeout_secs"]}))]
pub struct SettingsReset {
    pub keys: Vec<String>,
}

/// A refused change: nothing was saved.
#[derive(Serialize, Deserialize, ToSchema)]
pub struct SettingsErrors {
    pub errors: Vec<String>,
    /// Message per setting key.
    pub field_errors: Option<std::collections::BTreeMap<String, String>>,
}

/// Every setting with its description and current value (admin).
#[utoipa::path(get, path = "/api/v1/settings", tag = "settings", responses((status = 200, body = SettingsView)),
    security(("basic" = [])))]
fn get_settings() {}

/// Change settings (admin). All values are checked first; on any error nothing is saved.
#[utoipa::path(patch, path = "/api/v1/settings", tag = "settings", request_body = SettingsChange,
    responses((status = 200, body = SettingsView), (status = 400, body = SettingsErrors)), security(("basic" = [])))]
fn update_settings() {}

/// Put settings back to their built-in defaults (admin).
#[utoipa::path(post, path = "/api/v1/settings/reset", tag = "settings", request_body = SettingsReset,
    responses((status = 200, body = SettingsView), (status = 400, body = SettingsErrors)), security(("basic" = [])))]
fn reset_settings() {}

/// Run a section action (e.g. test the job storage) with unsaved values;
/// nothing is saved (admin). The result depends on the action.
#[utoipa::path(post, path = "/api/v1/settings/actions/{id}", tag = "settings", params(("id" = String, Path)),
    request_body = SettingsChange,
    responses((status = 200, body = serde_json::Value), (status = 400, body = SettingsErrors), (status = 404, body = Errors)),
    security(("basic" = [])))]
fn settings_action() {}

// ---- assets ----------------------------------------------------------------

#[derive(Serialize, Deserialize, ToSchema)]
pub struct AssetLevel {
    /// `enterprise`, `site`, `area`, `process_cell`, `production_unit`,
    /// `production_line`, `storage_zone`, `unit`, `work_cell`,
    /// `storage_unit`, `equipment_module` or `control_module`.
    pub id: String,
    pub label: String,
    /// 0 (enterprise) to 6 (control module); a child is always deeper.
    pub rank: u8,
    pub description: String,
    /// Levels that may sit directly below this one.
    pub children: Vec<String>,
}

#[derive(Serialize, Deserialize, ToSchema)]
pub struct AssetLevelList {
    pub levels: Vec<AssetLevel>,
}

/// A named link from an asset to the series that measure it.
#[derive(Serialize, Deserialize, ToSchema)]
pub struct Binding {
    /// Unique per asset, e.g. `temperature`.
    pub name: String,
    pub metric: String,
    /// Every tag listed must match; empty: every series of the metric.
    pub tags: Option<std::collections::BTreeMap<String, String>>,
    /// Engineering unit.
    pub unit: Option<String>,
    pub description: Option<String>,
}

/// An asset as created or replaced.
#[derive(Serialize, Deserialize, ToSchema)]
#[schema(example = json!({"name": "Oven 2", "level": "work_cell", "parent": "3f9a0c1d2e4b5a6c", "description": "Curing oven",
    "attributes": {"vendor": "Acme"}, "bindings": [{"name": "temperature", "metric": "line1.oven.temp", "tags": {"zone": "2"}, "unit": "°C"}]}))]
pub struct AssetInput {
    /// 1 to 256 bytes, no `/`; unique among its siblings.
    pub name: String,
    /// An ISA-95 level id (see `GET /api/v1/assets/levels`).
    pub level: String,
    /// The parent's id; leave out for a root.
    pub parent: Option<String>,
    pub description: Option<String>,
    /// Up to 64 free attributes.
    pub attributes: Option<std::collections::BTreeMap<String, String>>,
    /// Up to 256 bindings.
    pub bindings: Option<Vec<Binding>>,
}

#[derive(Serialize, Deserialize, ToSchema)]
pub struct Asset {
    pub id: String,
    pub name: String,
    pub level: String,
    pub parent: Option<String>,
    pub description: String,
    pub attributes: std::collections::BTreeMap<String, String>,
    pub bindings: Vec<Binding>,
    pub created: i64,
    pub updated: i64,
    /// Who last changed it.
    pub by: String,
    /// Names from the root down, joined with `/` (lists only).
    pub path: Option<String>,
}

#[derive(Serialize, Deserialize, ToSchema)]
pub struct AssetList {
    /// Sorted by path; each with `path` and `children` (a count).
    pub assets: Vec<J>,
}

#[derive(Serialize, Deserialize, ToSchema)]
pub struct AssetChild {
    pub id: String,
    pub name: String,
    pub level: String,
}

/// One asset with its path and direct children.
#[derive(Serialize, Deserialize, ToSchema)]
pub struct AssetDetail {
    #[serde(flatten)]
    pub asset: Asset,
    pub children: Vec<AssetChild>,
}

#[derive(Serialize, Deserialize, ToSchema)]
pub struct AssetDeleted {
    /// Children first.
    pub deleted: Vec<String>,
}

#[derive(Serialize, Deserialize, ToSchema)]
pub struct LatestValue {
    pub timestamp: i64,
    pub value: J,
    pub quality: Quality,
    /// The tags of the series the value came from.
    pub series: std::collections::BTreeMap<String, String>,
}

#[derive(Serialize, Deserialize, ToSchema)]
pub struct AssetValue {
    pub asset: String,
    pub path: String,
    pub binding: String,
    pub metric: String,
    pub tags: std::collections::BTreeMap<String, String>,
    pub unit: String,
    /// Null when the series has no value within the look-back.
    pub latest: Option<LatestValue>,
    /// Set when the caller may not read the metric (no value is shown).
    pub forbidden: Option<bool>,
}

#[derive(Serialize, Deserialize, ToSchema)]
pub struct AssetValues {
    pub values: Vec<AssetValue>,
    pub lookback_secs: i64,
}

/// The ISA-95 levels, top to bottom.
#[utoipa::path(get, path = "/api/v1/assets/levels", tag = "assets",
    responses((status = 200, body = AssetLevelList)), security((), ("bearer" = []), ("basic" = [])))]
fn asset_levels() {}

/// Every asset, sorted by path.
#[utoipa::path(get, path = "/api/v1/assets", tag = "assets",
    params(("q" = Option<String>, Query, description = "Text in the path, description, an attribute, a binding or its metric"),
        ("metric" = Option<String>, Query, description = "Only assets with a binding to this metric")),
    responses((status = 200, body = AssetList)), security((), ("bearer" = []), ("basic" = [])))]
fn list_assets() {}

/// Create an asset. Needs write access, and read access to every bound metric.
#[utoipa::path(post, path = "/api/v1/assets", tag = "assets", request_body = AssetInput,
    responses((status = 201, body = Asset), (status = 400, body = Errors), (status = 403, body = Errors), (status = 409, body = Errors)),
    security((), ("bearer" = []), ("basic" = [])))]
fn create_asset() {}

/// One asset, its path and its direct children.
#[utoipa::path(get, path = "/api/v1/assets/{id}", tag = "assets", params(("id" = String, Path)),
    responses((status = 200, body = AssetDetail), (status = 404, body = Errors)), security((), ("bearer" = []), ("basic" = [])))]
fn get_asset() {}

/// Replace an asset: rename, move (`parent`), change its level or bindings.
#[utoipa::path(put, path = "/api/v1/assets/{id}", tag = "assets", params(("id" = String, Path)), request_body = AssetInput,
    responses((status = 200, body = Asset), (status = 400, body = Errors), (status = 404, body = Errors), (status = 409, body = Errors)),
    security((), ("bearer" = []), ("basic" = [])))]
fn update_asset() {}

/// Delete an asset. An asset with children needs `recursive=true`.
#[utoipa::path(delete, path = "/api/v1/assets/{id}", tag = "assets",
    params(("id" = String, Path), ("recursive" = Option<bool>, Query, description = "Also delete every asset below")),
    responses((status = 200, body = AssetDeleted), (status = 404, body = Errors), (status = 409, body = Errors)),
    security((), ("bearer" = []), ("basic" = [])))]
fn delete_asset() {}

/// The latest value of each series bound to an asset.
#[utoipa::path(get, path = "/api/v1/assets/{id}/values", tag = "assets",
    params(("id" = String, Path), ("lookback_secs" = Option<i64>, Query, description = "How far back to look; default 3600, at most 31 days"),
        ("descendants" = Option<bool>, Query, description = "Include every asset below")),
    responses((status = 200, body = AssetValues), (status = 404, body = Errors)), security((), ("bearer" = []), ("basic" = [])))]
fn asset_values() {}

// ---- compression -------------------------------------------------------------

#[derive(Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum CompressionMode {
    /// Store a value when it differs from the last stored one by more than the deviation (read back as steps).
    Deadband,
    /// Store a value when a line from the last stored one can no longer pass within the deviation of every value since (read back by interpolation).
    SwingingDoor,
}

/// Compression of a metric, or of every metric under a prefix (`plant1.*`).
#[derive(Serialize, Deserialize, ToSchema)]
#[schema(example = json!({"metric": "line1.oven.temp", "mode": "swinging_door", "deviation": 0.5, "max_interval_ms": 3600000, "note": "sensor accuracy ±0.5 °C"}))]
pub struct CompressionRule {
    /// A metric name, or a prefix ending in `*`. The longest match wins.
    pub metric: String,
    pub mode: CompressionMode,
    /// The error band, in the metric's unit (at least 0).
    pub deviation: f64,
    /// Store a value at least this often (data time); 0 or absent: no limit.
    pub max_interval_ms: Option<i64>,
    pub note: Option<String>,
}

#[derive(Serialize, Deserialize, ToSchema)]
pub struct CompressionRules {
    /// `[compression] enabled`.
    pub enabled: bool,
    pub rules: Vec<CompressionRule>,
}

#[derive(Serialize, Deserialize, ToSchema)]
pub struct CompressionMetricStats {
    pub metric: String,
    /// The rule that applies now, if any.
    pub rule: Option<String>,
    pub received: u64,
    pub stored: u64,
    /// received / stored.
    pub ratio: Option<f64>,
}

/// Since this server started.
#[derive(Serialize, Deserialize, ToSchema)]
pub struct CompressionStats {
    pub enabled: bool,
    pub received: u64,
    pub stored: u64,
    pub ratio: Option<f64>,
    /// Values the swinging door holds in memory.
    pub held: u64,
    pub series: u64,
    /// Values stored uncompressed because `[compression] max_series` was reached.
    pub untracked: u64,
    pub metrics: Vec<CompressionMetricStats>,
}

#[derive(Serialize, Deserialize, ToSchema)]
pub struct CompressionPreview {
    pub metric: String,
    pub mode: CompressionMode,
    pub deviation: f64,
    pub max_interval_ms: Option<i64>,
    /// Only series with these tags.
    pub tags: Option<std::collections::BTreeMap<String, String>>,
    pub start_absolute: i64,
    /// Default now.
    pub end_absolute: Option<i64>,
}

#[derive(Serialize, Deserialize, ToSchema)]
pub struct CompressionSample {
    /// Up to 2,000 values of the first series, `[timestamp, value]`.
    pub original: Vec<J>,
    /// The ones the rule keeps.
    pub kept: Vec<J>,
}

#[derive(Serialize, Deserialize, ToSchema)]
pub struct CompressionPreviewResult {
    pub series: u64,
    pub received: u64,
    pub stored: u64,
    pub ratio: Option<f64>,
    pub sample: CompressionSample,
}

/// Whether compression is on, and the rules.
#[utoipa::path(get, path = "/api/v1/compression", tag = "compression",
    responses((status = 200, body = CompressionRules)), security((), ("bearer" = []), ("basic" = [])))]
fn compression_rules() {}

/// Add or replace a rule. Admin only. Held values are stored first.
#[utoipa::path(post, path = "/api/v1/compression/rules", tag = "compression", request_body = CompressionRule,
    responses((status = 200, body = CompressionRule), (status = 400, body = Errors), (status = 401, body = Errors)),
    security(("bearer" = []), ("basic" = [])))]
fn put_compression_rule() {}

/// Remove a rule (the metric name or prefix, URL-encoded). Admin only.
#[utoipa::path(delete, path = "/api/v1/compression/rules/{metric}", tag = "compression", params(("metric" = String, Path)),
    responses((status = 204, description = "Removed"), (status = 404, body = Errors)), security(("bearer" = []), ("basic" = [])))]
fn delete_compression_rule() {}

/// Values received and stored by compression rules since the server started.
#[utoipa::path(get, path = "/api/v1/compression/stats", tag = "compression",
    responses((status = 200, body = CompressionStats)), security((), ("bearer" = []), ("basic" = [])))]
fn compression_stats() {}

/// Run a rule over stored data (at most 2 million values) and report what it would keep. Changes nothing.
#[utoipa::path(post, path = "/api/v1/compression/preview", tag = "compression", request_body = CompressionPreview,
    responses((status = 200, body = CompressionPreviewResult), (status = 400, body = Errors)),
    security((), ("bearer" = []), ("basic" = [])))]
fn compression_preview() {}

// ---- type locks --------------------------------------------------------------

#[derive(Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum DataType {
    /// Whole and decimal numbers.
    Number,
    /// `true` or `false`.
    Bool,
    String,
    /// A flat list of numbers.
    Array,
}

/// A metric that accepts values of one data type only.
#[derive(Serialize, Deserialize, ToSchema)]
#[schema(example = json!({"metric": "line1.energy.kwh", "type": "number"}))]
pub struct TypeLock {
    pub metric: String,
    /// Default `number`.
    pub r#type: Option<DataType>,
}

#[derive(Serialize, Deserialize, ToSchema)]
pub struct TypeLocks {
    pub locks: Vec<TypeLock>,
}

/// The metrics locked to a data type.
#[utoipa::path(get, path = "/api/v1/type-locks", tag = "data",
    responses((status = 200, body = TypeLocks)), security((), ("bearer" = []), ("basic" = [])))]
fn type_locks() {}

/// Lock a metric to a data type: values of any other type are refused, on every server. Admin only.
/// Only a metric that holds no data yet can be locked.
#[utoipa::path(post, path = "/api/v1/type-locks", tag = "data", request_body = TypeLock,
    responses((status = 200, body = TypeLock), (status = 400, body = Errors), (status = 401, body = Errors),
        (status = 409, description = "The metric holds data, or is locked to another type", body = Errors),
        (status = 503, description = "Storage is away, or a server did not confirm; nothing was locked", body = Errors)),
    security(("bearer" = []), ("basic" = [])))]
fn put_type_lock() {}

/// Remove a metric's type lock (the name URL-encoded). Stored values stay. Admin only.
#[utoipa::path(delete, path = "/api/v1/type-locks/{metric}", tag = "data", params(("metric" = String, Path)),
    responses((status = 204, description = "Removed"), (status = 404, body = Errors)), security(("bearer" = []), ("basic" = [])))]
fn delete_type_lock() {}

// ---- alerts ----------------------------------------------------------------

/// Alerts, newest first, with the counts of unresolved ones.
#[derive(Serialize, Deserialize, ToSchema)]
pub struct AlertList {
    pub alerts: Vec<crate::alerts::Alert>,
    /// Unresolved and not acknowledged.
    pub firing: usize,
    pub acknowledged: usize,
    /// Parts that could not be read (the database is down).
    pub warnings: Vec<String>,
}

/// The alert rules in force.
#[derive(Serialize, Deserialize, ToSchema)]
pub struct AlertRules {
    pub rules: Vec<crate::alerts::AlertRule>,
    /// True while the built-in rules are used.
    pub builtin: bool,
}

/// Alerts. `state=active` (default) lists unresolved alerts, `history` resolved ones (newest first, at most
/// `limit`), `all` both. `since` keeps alerts that changed at or after that time (ms since the epoch).
#[utoipa::path(get, path = "/api/v1/alerts", tag = "alerts",
    params(
        ("state" = Option<String>, Query, description = "active (default), history or all"),
        ("limit" = Option<usize>, Query, description = "Most resolved alerts to return (default 200, at most 1000)"),
        ("since" = Option<i64>, Query, description = "Only alerts changed at or after this time, ms since the epoch")
    ),
    responses((status = 200, body = AlertList), (status = 400, body = Errors), (status = 401, body = Errors)),
    security(("bearer" = []), ("basic" = [])))]
fn list_alerts() {}

/// Acknowledge an unresolved alert with a note (audited as `alert.acknowledge`).
#[utoipa::path(post, path = "/api/v1/alerts/{id}/acknowledge", tag = "alerts",
    params(("id" = String, Path, description = "Alert id")),
    request_body = crate::alerts::Acknowledge,
    responses((status = 200, body = crate::alerts::Alert), (status = 400, body = Errors), (status = 404, body = Errors),
        (status = 409, description = "Already acknowledged or resolved", body = Errors)),
    security(("bearer" = []), ("basic" = [])))]
fn acknowledge_alert() {}

/// The alert rules (the built-in ones until an administrator changes them).
#[utoipa::path(get, path = "/api/v1/alerts/rules", tag = "alerts",
    responses((status = 200, body = AlertRules)), security(("bearer" = []), ("basic" = [])))]
fn get_alert_rules() {}

/// Replace every alert rule (administrators).
#[utoipa::path(put, path = "/api/v1/alerts/rules", tag = "alerts", request_body = crate::alerts::RulesChange,
    responses((status = 200, body = AlertRules), (status = 400, body = Errors), (status = 403, body = Errors)),
    security(("basic" = [])))]
fn put_alert_rules() {}

/// Go back to the built-in alert rules (administrators).
#[utoipa::path(post, path = "/api/v1/alerts/rules/reset", tag = "alerts",
    responses((status = 200, body = AlertRules), (status = 403, body = Errors)), security(("basic" = [])))]
fn reset_alert_rules() {}
