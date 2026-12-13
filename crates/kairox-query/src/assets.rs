//! ISA-95 asset hierarchy: the plant as a tree of equipment (enterprise,
//! site, area, work centers, work units, and the ISA-88 equipment and
//! control modules below them), each asset with free attributes and
//! *bindings*: named links from the asset to the series that measure it
//! (`temperature` → metric `line1.oven.temp`, tags `{zone: 2}`).
//!
//! Assets are stored in the metadata store (service [`SERVICE`], one key
//! per asset holding its JSON), so every node sees the same tree and the
//! public metadata API cannot change them (services starting with `_` need
//! admin). The tree is small (thousands of assets, not millions), so it is
//! read whole and checked in memory.

use futures::{StreamExt, TryStreamExt};
use kairox_core::{Error, Result, Timestamp};
use kairox_storage::Storage;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap};

pub const SERVICE: &str = "_assets";
const KEY: &str = "asset";

/// Most assets in one installation.
pub const MAX_ASSETS: usize = 100_000;
const MAX_NAME: usize = 256;
const MAX_TEXT: usize = 4096;
const MAX_ATTRIBUTES: usize = 64;
const MAX_BINDINGS: usize = 256;

/// The equipment levels of ISA-95 Part 1 (role-based equipment hierarchy),
/// with the ISA-88 modules below the work units.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Level {
    Enterprise,
    Site,
    Area,
    ProcessCell,
    ProductionUnit,
    ProductionLine,
    StorageZone,
    Unit,
    WorkCell,
    StorageUnit,
    EquipmentModule,
    ControlModule,
}

/// Every level, top to bottom.
pub const LEVELS: [Level; 12] = [
    Level::Enterprise,
    Level::Site,
    Level::Area,
    Level::ProcessCell,
    Level::ProductionUnit,
    Level::ProductionLine,
    Level::StorageZone,
    Level::Unit,
    Level::WorkCell,
    Level::StorageUnit,
    Level::EquipmentModule,
    Level::ControlModule,
];

impl Level {
    /// Depth in the hierarchy: 0 enterprise to 6 control module. A child is
    /// always deeper than its parent; levels may be skipped.
    pub fn rank(self) -> u8 {
        use Level::*;
        match self {
            Enterprise => 0,
            Site => 1,
            Area => 2,
            ProcessCell | ProductionUnit | ProductionLine | StorageZone => 3,
            Unit | WorkCell | StorageUnit => 4,
            EquipmentModule => 5,
            ControlModule => 6,
        }
    }

    pub fn label(self) -> &'static str {
        use Level::*;
        match self {
            Enterprise => "Enterprise",
            Site => "Site",
            Area => "Area",
            ProcessCell => "Process cell",
            ProductionUnit => "Production unit",
            ProductionLine => "Production line",
            StorageZone => "Storage zone",
            Unit => "Unit",
            WorkCell => "Work cell",
            StorageUnit => "Storage unit",
            EquipmentModule => "Equipment module",
            ControlModule => "Control module",
        }
    }

    pub fn id(self) -> &'static str {
        use Level::*;
        match self {
            Enterprise => "enterprise",
            Site => "site",
            Area => "area",
            ProcessCell => "process_cell",
            ProductionUnit => "production_unit",
            ProductionLine => "production_line",
            StorageZone => "storage_zone",
            Unit => "unit",
            WorkCell => "work_cell",
            StorageUnit => "storage_unit",
            EquipmentModule => "equipment_module",
            ControlModule => "control_module",
        }
    }

    pub fn description(self) -> &'static str {
        use Level::*;
        match self {
            Enterprise => "The company: one or more sites.",
            Site => "A plant or location.",
            Area => "A part of a site with its own production purpose.",
            ProcessCell => "Batch production (work center). Holds units.",
            ProductionUnit => "Continuous production (work center). Holds units.",
            ProductionLine => "Discrete production (work center). Holds work cells.",
            StorageZone => "Material storage (work center). Holds storage units.",
            Unit => "A work unit of a process cell or production unit, e.g. a reactor.",
            WorkCell => "A work unit of a production line, e.g. a press.",
            StorageUnit => "A work unit of a storage zone, e.g. a tank or silo.",
            EquipmentModule => "Equipment inside a unit, e.g. a dosing system (ISA-88).",
            ControlModule => "The lowest level: a sensor, valve or motor (ISA-88).",
        }
    }

    /// Whether `child` may sit directly below `self`.
    pub fn allows(self, child: Level) -> bool {
        use Level::*;
        if child.rank() <= self.rank() {
            return false;
        }
        // A work unit directly below a work center must be of its kind.
        !matches!(
            (self, child),
            (ProcessCell | ProductionUnit, WorkCell | StorageUnit)
                | (ProductionLine, Unit | StorageUnit)
                | (StorageZone, Unit | WorkCell)
        )
    }
}

/// A named link from an asset to the series that measure it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Binding {
    /// What the series is to the asset, e.g. `temperature`. Unique per asset.
    pub name: String,
    pub metric: String,
    /// Which series of the metric: every tag listed must match. Empty: all.
    #[serde(default)]
    pub tags: BTreeMap<String, String>,
    /// Engineering unit, e.g. `°C`.
    #[serde(default)]
    pub unit: String,
    #[serde(default)]
    pub description: String,
}

/// One asset as stored and returned.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Asset {
    pub id: String,
    pub name: String,
    pub level: Level,
    /// `None` for a root.
    #[serde(default)]
    pub parent: Option<String>,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub attributes: BTreeMap<String, String>,
    #[serde(default)]
    pub bindings: Vec<Binding>,
    pub created: Timestamp,
    pub updated: Timestamp,
    /// Who last changed it.
    pub by: String,
}

/// What a client sends to create or replace an asset.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AssetInput {
    pub name: String,
    pub level: Level,
    #[serde(default)]
    pub parent: Option<String>,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub attributes: BTreeMap<String, String>,
    #[serde(default)]
    pub bindings: Vec<Binding>,
}

/// Why a change was refused.
#[derive(Debug)]
pub enum AssetError {
    /// The request is wrong (HTTP 400).
    Invalid(String),
    /// No such asset (404).
    NotFound(String),
    /// The tree forbids it, e.g. deleting an asset with children (409).
    Conflict(String),
    Storage(Error),
}

impl From<Error> for AssetError {
    fn from(e: Error) -> Self {
        AssetError::Storage(e)
    }
}

type R<T> = std::result::Result<T, AssetError>;

fn invalid<T>(m: impl Into<String>) -> R<T> {
    Err(AssetError::Invalid(m.into()))
}

impl AssetInput {
    /// Checks that need no other asset.
    pub fn validate(&self) -> R<()> {
        let name = self.name.trim();
        if name.is_empty() || name.len() > MAX_NAME {
            return invalid(format!("name must be 1 to {MAX_NAME} bytes"));
        }
        if name != self.name {
            return invalid("name may not start or end with spaces");
        }
        if name.contains('/') {
            return invalid("name may not contain / (it separates the levels of a path)");
        }
        if self.description.len() > MAX_TEXT {
            return invalid(format!("description may be at most {MAX_TEXT} bytes"));
        }
        if self.attributes.len() > MAX_ATTRIBUTES {
            return invalid(format!("at most {MAX_ATTRIBUTES} attributes"));
        }
        if self.attributes.iter().any(|(k, v)| k.is_empty() || k.len() > MAX_NAME || v.len() > MAX_TEXT) {
            return invalid(format!("attribute names must be 1 to {MAX_NAME} bytes, values at most {MAX_TEXT}"));
        }
        if self.bindings.len() > MAX_BINDINGS {
            return invalid(format!("at most {MAX_BINDINGS} bindings"));
        }
        let mut names = BTreeSet::new();
        for b in &self.bindings {
            if b.name.trim().is_empty() || b.name.len() > MAX_NAME {
                return invalid(format!("binding names must be 1 to {MAX_NAME} bytes"));
            }
            if !names.insert(b.name.as_str()) {
                return invalid(format!("binding {} is listed twice", b.name));
            }
            if b.metric.is_empty() || b.metric.len() > 4096 {
                return invalid(format!("binding {}: metric must be 1 to 4096 bytes", b.name));
            }
            if b.metric.starts_with(crate::corrections::RESERVED) {
                return invalid(format!("binding {}: KairoX's own metrics cannot be bound", b.name));
            }
            if b.tags.len() > 64 || b.tags.iter().any(|(k, v)| k.is_empty() || v.is_empty()) {
                return invalid(format!("binding {}: at most 64 tags, none empty", b.name));
            }
            if b.unit.len() > 64 || b.description.len() > MAX_TEXT {
                return invalid(format!("binding {}: unit at most 64 bytes, description at most {MAX_TEXT}", b.name));
            }
        }
        Ok(())
    }
}

/// The whole tree, as read from the store.
#[derive(Debug, Clone, Default)]
pub struct Tree {
    pub assets: BTreeMap<String, Asset>,
}

impl Tree {
    pub fn children(&self, id: Option<&str>) -> impl Iterator<Item = &Asset> {
        self.assets.values().filter(move |a| a.parent.as_deref() == id)
    }

    /// `Site/Area/Line 1`: the names from the root down.
    pub fn path(&self, id: &str) -> String {
        let mut names = Vec::new();
        let mut cur = self.assets.get(id);
        while let Some(a) = cur {
            names.push(a.name.as_str());
            if names.len() > 64 {
                break;
            }
            cur = a.parent.as_deref().and_then(|p| self.assets.get(p));
        }
        names.reverse();
        names.join("/")
    }

    /// The asset and every asset below it, parents before children.
    pub fn subtree(&self, id: &str) -> Vec<&Asset> {
        let mut by_parent: HashMap<&str, Vec<&Asset>> = HashMap::new();
        for a in self.assets.values() {
            if let Some(p) = a.parent.as_deref() {
                by_parent.entry(p).or_default().push(a);
            }
        }
        let mut out = Vec::new();
        let Some(root) = self.assets.get(id) else { return out };
        let mut stack = vec![root];
        while let Some(a) = stack.pop() {
            out.push(a);
            if let Some(c) = by_parent.get(a.id.as_str()) {
                stack.extend(c.iter().rev());
            }
        }
        out
    }

    /// Assets with a binding to `metric`, and the binding.
    pub fn bound_to<'a>(&'a self, metric: &'a str) -> impl Iterator<Item = (&'a Asset, &'a Binding)> + 'a {
        self.assets
            .values()
            .flat_map(move |a| a.bindings.iter().filter(move |b| b.metric == metric).map(move |b| (a, b)))
    }

    /// Check `input` as asset `id` (new or existing) against the tree.
    pub fn check(&self, id: &str, input: &AssetInput) -> R<()> {
        input.validate()?;
        if let Some(p) = &input.parent {
            let Some(parent) = self.assets.get(p) else {
                return invalid(format!("parent {p} does not exist"));
            };
            if !parent.level.allows(input.level) {
                return invalid(format!(
                    "a {} cannot be placed below a {}",
                    input.level.label().to_lowercase(),
                    parent.level.label().to_lowercase()
                ));
            }
            // Moving an asset below itself would cut it off the tree.
            let mut cur = Some(parent);
            while let Some(a) = cur {
                if a.id == id {
                    return invalid("an asset cannot be moved below itself");
                }
                cur = a.parent.as_deref().and_then(|p| self.assets.get(p));
            }
        }
        if self.children(input.parent.as_deref()).any(|s| s.id != id && s.name == input.name) {
            return Err(AssetError::Conflict(format!("there is already an asset named {} here", input.name)));
        }
        // Children must still fit below the asset's (new) level.
        if let Some(c) = self.children(Some(id)).find(|c| !input.level.allows(c.level)) {
            return invalid(format!(
                "{} has a {} below it, which cannot sit below a {}",
                input.name,
                c.level.label().to_lowercase(),
                input.level.label().to_lowercase()
            ));
        }
        Ok(())
    }
}

/// Read every asset.
pub async fn load(store: &dyn Storage) -> Result<Tree> {
    let ids = store.meta_keys(SERVICE, KEY).await?;
    let assets: Vec<Option<Asset>> = futures::stream::iter(ids)
        .map(|id| async move {
            let text = store.meta_get(SERVICE, KEY, &id).await?;
            Ok::<_, Error>(text.and_then(|t| serde_json::from_str::<Asset>(&t).ok()))
        })
        .buffer_unordered(32)
        .try_collect()
        .await?;
    Ok(Tree { assets: assets.into_iter().flatten().map(|a| (a.id.clone(), a)).collect() })
}

async fn put(store: &dyn Storage, a: &Asset) -> Result<()> {
    let text = serde_json::to_string(a).map_err(|e| Error::Storage(e.to_string()))?;
    store.meta_put(SERVICE, KEY, &a.id, &text).await
}

fn new_id() -> String {
    let mut b = [0u8; 8];
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    // Unique enough for ids: time, a counter and the process id, mixed.
    static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let mut x = (t as u64) ^ n.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ (u64::from(std::process::id()) << 40);
    for byte in &mut b {
        x ^= x >> 33;
        x = x.wrapping_mul(0xff51_afd7_ed55_8ccd);
        x ^= x >> 29;
        *byte = x as u8;
    }
    b.iter().map(|v| format!("{v:02x}")).collect()
}

/// Create an asset; returns it with its id.
pub async fn create(store: &dyn Storage, input: AssetInput, by: &str, now: Timestamp) -> R<Asset> {
    let tree = load(store).await?;
    if tree.assets.len() >= MAX_ASSETS {
        return Err(AssetError::Conflict(format!("at most {MAX_ASSETS} assets")));
    }
    let id = loop {
        let id = new_id();
        if !tree.assets.contains_key(&id) {
            break id;
        }
    };
    tree.check(&id, &input)?;
    let a = Asset {
        id,
        name: input.name,
        level: input.level,
        parent: input.parent,
        description: input.description,
        attributes: input.attributes,
        bindings: input.bindings,
        created: now,
        updated: now,
        by: by.to_string(),
    };
    put(store, &a).await?;
    Ok(a)
}

/// Replace an asset (it keeps its id and creation time).
pub async fn update(store: &dyn Storage, id: &str, input: AssetInput, by: &str, now: Timestamp) -> R<Asset> {
    let tree = load(store).await?;
    let Some(old) = tree.assets.get(id) else {
        return Err(AssetError::NotFound(format!("no asset {id}")));
    };
    tree.check(id, &input)?;
    let a = Asset {
        id: id.to_string(),
        name: input.name,
        level: input.level,
        parent: input.parent,
        description: input.description,
        attributes: input.attributes,
        bindings: input.bindings,
        created: old.created,
        updated: now,
        by: by.to_string(),
    };
    put(store, &a).await?;
    Ok(a)
}

/// Delete an asset; with `recursive`, everything below it too, else it
/// must have no children. Returns the ids deleted.
pub async fn delete(store: &dyn Storage, id: &str, recursive: bool) -> R<Vec<String>> {
    let tree = load(store).await?;
    if !tree.assets.contains_key(id) {
        return Err(AssetError::NotFound(format!("no asset {id}")));
    }
    let all = tree.subtree(id);
    if all.len() > 1 && !recursive {
        return Err(AssetError::Conflict(format!(
            "{} has {} assets below it; delete them first or use recursive=true",
            tree.path(id),
            all.len() - 1
        )));
    }
    // Children first, so a failure never leaves orphans.
    let ids: Vec<String> = all.iter().rev().map(|a| a.id.clone()).collect();
    for i in &ids {
        store.meta_delete(SERVICE, KEY, i).await?;
    }
    Ok(ids)
}

#[cfg(test)]
mod tests {
    use super::*;
    use kairox_storage::memory::MemoryStore;

    fn input(name: &str, level: Level, parent: Option<&str>) -> AssetInput {
        AssetInput {
            name: name.into(),
            level,
            parent: parent.map(str::to_string),
            description: String::new(),
            attributes: Default::default(),
            bindings: Vec::new(),
        }
    }

    #[test]
    fn levels() {
        use Level::*;
        assert!(Enterprise.allows(Site));
        assert!(Site.allows(ProductionLine), "levels may be skipped");
        assert!(!Site.allows(Enterprise) && !Site.allows(Site));
        assert!(ProcessCell.allows(Unit) && !ProcessCell.allows(WorkCell));
        assert!(ProductionLine.allows(WorkCell) && !ProductionLine.allows(Unit));
        assert!(StorageZone.allows(StorageUnit) && !StorageZone.allows(Unit));
        assert!(ProductionLine.allows(EquipmentModule));
        assert!(EquipmentModule.allows(ControlModule) && !ControlModule.allows(ControlModule));
        assert!(LEVELS.windows(2).all(|w| w[0].rank() <= w[1].rank()));
        let json = serde_json::to_string(&ProcessCell).unwrap();
        assert_eq!(json, "\"process_cell\"");
        assert_eq!(ProcessCell.id(), "process_cell");
    }

    #[tokio::test]
    async fn tree_lifecycle() {
        let s = MemoryStore::new();
        let ent = create(&s, input("Acme", Level::Enterprise, None), "admin", 1).await.unwrap();
        let site = create(&s, input("Pune", Level::Site, Some(&ent.id)), "admin", 2).await.unwrap();
        let line = create(&s, input("Line 1", Level::ProductionLine, Some(&site.id)), "admin", 3).await.unwrap();
        let mut press = input("Press", Level::WorkCell, Some(&line.id));
        press.bindings.push(Binding {
            name: "force".into(),
            metric: "press.force".into(),
            tags: [("line".to_string(), "1".to_string())].into(),
            unit: "kN".into(),
            description: String::new(),
        });
        let press = create(&s, press, "admin", 4).await.unwrap();

        let t = load(&s).await.unwrap();
        assert_eq!(t.assets.len(), 4);
        assert_eq!(t.path(&press.id), "Acme/Pune/Line 1/Press");
        assert_eq!(
            t.subtree(&site.id).iter().map(|a| a.name.as_str()).collect::<Vec<_>>(),
            ["Pune", "Line 1", "Press"]
        );
        assert_eq!(t.bound_to("press.force").count(), 1);

        // Wrong level, duplicate name, cycle, missing parent.
        let e = create(&s, input("R1", Level::Unit, Some(&line.id)), "a", 5).await;
        assert!(matches!(e, Err(AssetError::Invalid(m)) if m.contains("cannot be placed")));
        let e = create(&s, input("Line 1", Level::ProductionLine, Some(&site.id)), "a", 5).await;
        assert!(matches!(e, Err(AssetError::Conflict(_))));
        let e = update(&s, &site.id, input("Pune", Level::Site, Some(&press.id)), "a", 5).await;
        assert!(matches!(e, Err(AssetError::Invalid(_))));
        let e = update(&s, &line.id, input("Line 1", Level::ProductionLine, Some(&line.id)), "a", 5).await;
        assert!(matches!(e, Err(AssetError::Invalid(_))), "below itself");
        let e = create(&s, input("X", Level::Site, Some("nope")), "a", 5).await;
        assert!(matches!(e, Err(AssetError::Invalid(_))));
        // Changing a level so a child no longer fits.
        let e = update(&s, &line.id, input("Line 1", Level::ProcessCell, Some(&site.id)), "a", 5).await;
        assert!(matches!(e, Err(AssetError::Invalid(m)) if m.contains("work cell")));

        // Rename and move keep id and creation time.
        let moved =
            update(&s, &line.id, input("Line A", Level::ProductionLine, Some(&ent.id)), "bob", 9).await.unwrap();
        assert_eq!((moved.created, moved.updated, moved.by.as_str()), (3, 9, "bob"));
        assert_eq!(load(&s).await.unwrap().path(&press.id), "Acme/Line A/Press");

        let e = delete(&s, &ent.id, false).await;
        assert!(matches!(e, Err(AssetError::Conflict(_))));
        let gone = delete(&s, &line.id, true).await.unwrap();
        assert_eq!(gone, [press.id.clone(), line.id.clone()]);
        assert_eq!(load(&s).await.unwrap().assets.len(), 2);
        assert!(matches!(delete(&s, &line.id, true).await, Err(AssetError::NotFound(_))));
    }

    #[test]
    fn input_checks() {
        let ok = input("Tank 1", Level::StorageUnit, None);
        assert!(ok.validate().is_ok());
        for bad in ["", " x", "a/b"] {
            assert!(input(bad, Level::Site, None).validate().is_err(), "{bad:?}");
        }
        let mut dup = ok.clone();
        let b = Binding {
            name: "level".into(),
            metric: "tank.level".into(),
            tags: Default::default(),
            unit: "%".into(),
            description: String::new(),
        };
        dup.bindings = vec![b.clone(), b.clone()];
        assert!(dup.validate().is_err());
        let mut reserved = ok.clone();
        reserved.bindings = vec![Binding { metric: "_kairox.annotations".into(), ..b }];
        assert!(reserved.validate().is_err());
        assert!(serde_json::from_str::<AssetInput>(r#"{"name":"x","level":"bogus"}"#).is_err());
        assert!(serde_json::from_str::<AssetInput>(r#"{"name":"x","level":"site","extra":1}"#).is_err());
    }
}
