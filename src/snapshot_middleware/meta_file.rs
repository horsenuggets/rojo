use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
};

use anyhow::{format_err, Context};
use indexmap::IndexMap;
use memofs::{IoResultExt as _, Vfs};
use rbx_dom_weak::{
    types::{Attributes, Variant},
    Ustr,
};
use serde::{Deserialize, Serialize};

use crate::{
    json,
    project::DEFAULT_PROJECT_NAMES,
    resolution::{
        normalize_json_variant, normalize_property_names, AmbiguousValue, UnresolvedValue,
    },
    snapshot::{InstanceMetadata, InstanceSnapshot, InstigatingSource},
    snapshot_middleware::Middleware,
    syncback::{FsSnapshot, SyncbackSnapshot},
    variant_eq::variant_eq_exact,
    RojoRef, REF_ID_ATTRIBUTE_NAME,
};

/// Stages metadata in its existing format, including an empty rewrite that
/// clears old overrides. Both files are applied by the readers, so dual files
/// cannot safely receive the same payload (IDs, schemas, and inline children
/// would be applied twice). Like model and scoped writers, refuse that case
/// rather than removing a file or changing ignored/scoped ownership.
pub(super) fn write_metadata<T: Serialize>(
    vfs: &Vfs,
    output: &mut FsSnapshot,
    json_path: &Path,
    metadata: &T,
    empty: bool,
) -> anyhow::Result<()> {
    let (path, exists) = metadata_write_path(vfs, json_path)?;
    if !empty || exists {
        output.add_file(
            path,
            json::to_vec_pretty(metadata).context("could not serialize metadata")?,
        );
    }
    Ok(())
}

/// Readers apply both sidecars in order, but writers cannot safely split one
/// instance's new metadata between two owners. Refuse before staging a rewrite;
/// the typed conflict also prevents destructive directory-to-model fallback.
pub(crate) fn metadata_write_path(vfs: &Vfs, json_path: &Path) -> anyhow::Result<(PathBuf, bool)> {
    let jsonc_path = json_path.with_extension("jsonc");
    let is_file = |path: &Path| -> anyhow::Result<bool> {
        Ok(vfs
            .metadata(path)
            .with_not_found()?
            .is_some_and(|metadata| metadata.is_file()))
    };
    let json_exists = is_file(json_path)?;
    let jsonc_exists = is_file(&jsonc_path)?;
    if json_exists && jsonc_exists {
        return Err(crate::syncback::OwnershipConflict(format!(
            "Both {} and {} hold this instance's metadata, so it can't be safely rewritten",
            json_path.display(),
            jsonc_path.display()
        ))
        .into());
    }
    Ok((
        if jsonc_exists {
            jsonc_path
        } else {
            json_path.to_owned()
        },
        json_exists || jsonc_exists,
    ))
}

/// Splits serializable values into metadata properties and attributes, sorted
/// by name.
///
/// Instance properties live in a hash map whose order changes from run to run,
/// so sorting is what makes a fresh syncback of the same place write the same
/// files every time.
///
/// Internal `RBX` attributes are left out.
pub fn serialize_values<'a>(
    class: &str,
    values: impl IntoIterator<Item = (Ustr, &'a Variant)>,
) -> (
    IndexMap<Ustr, UnresolvedValue>,
    Option<IndexMap<String, UnresolvedValue>>,
) {
    let mut values: Vec<_> = values.into_iter().collect();
    values.sort_unstable_by(|(a, _), (b, _)| a.as_str().cmp(b.as_str()));

    let mut properties = IndexMap::new();
    let mut attributes = None;
    for (name, value) in values {
        match value {
            Variant::Attributes(attrs) => {
                let attributes = attributes.get_or_insert_with(IndexMap::new);
                for (attr_name, attr_value) in attrs.iter() {
                    if attr_name.starts_with("RBX") {
                        continue;
                    }
                    attributes.insert(
                        attr_name.clone(),
                        UnresolvedValue::from_variant_unambiguous(attr_value.clone()),
                    );
                }
            }
            _ => {
                properties.insert(
                    name,
                    UnresolvedValue::from_variant(value.clone(), class, &name),
                );
            }
        }
    }
    (properties, attributes)
}

/// Returns the `id` to write to a metadata file, given the ID the instance
/// already has and the attributes being written.
///
/// Reading a file lets its `Rojo_Id` attribute override the metadata ID. Keeping
/// an old ID beside a new attribute would write a stale value that disappears
/// on the next syncback. Only keep the metadata ID when no valid attribute
/// supplies the instance's ID.
pub(super) fn metadata_id(
    specified_id: Option<&RojoRef>,
    attributes: Option<&IndexMap<String, UnresolvedValue>>,
) -> Option<String> {
    let id = specified_id?.to_string();
    let carried = match attributes.and_then(|attributes| attributes.get(REF_ID_ATTRIBUTE_NAME)) {
        Some(UnresolvedValue::FullyQualified(Variant::String(_)))
        | Some(UnresolvedValue::Ambiguous(AmbiguousValue::String(_))) => true,
        Some(UnresolvedValue::FullyQualified(Variant::BinaryString(value))) => {
            str::from_utf8(value.as_ref()).is_ok()
        }
        _ => false,
    };
    (!carried).then_some(id)
}

/// The key order of a metadata file that already exists. Rewriting the file in
/// this order keeps unchanged keys where they were, so an edit to one property
/// shows up as a one-line diff instead of the whole file being reshuffled.
#[derive(Debug, Default, PartialEq)]
struct ExistingKeyOrder {
    properties: Vec<String>,
    attributes: Vec<String>,
}

/// The values a metadata file already holds, as written.
#[derive(Debug, Default, Deserialize)]
struct ExistingValues {
    #[serde(default)]
    properties: IndexMap<Ustr, UnresolvedValue>,
    #[serde(default)]
    attributes: IndexMap<String, UnresolvedValue>,
}

/// A metadata file that already exists, used to rewrite it with the smallest
/// possible diff: keys keep their order, and values that didn't change keep
/// exactly the text they had.
#[derive(Debug, Default)]
struct ExistingMetadata {
    order: ExistingKeyOrder,
    values: ExistingValues,
}

impl ExistingMetadata {
    /// Reads `path` or its `.jsonc` sibling. A missing or unreadable file
    /// leaves everything as it was produced.
    fn read(vfs: &Vfs, path: &Path) -> Self {
        let jsonc = path.with_extension("jsonc");
        for candidate in [path, jsonc.as_path()] {
            if let Ok(Some(contents)) = vfs.read(candidate).with_not_found() {
                let Ok(text) = str::from_utf8(&contents) else {
                    continue;
                };
                if let Some(order) = ExistingKeyOrder::parse(text) {
                    return Self {
                        order,
                        values: json::from_str(text).unwrap_or_default(),
                    };
                }
            }
        }
        Self::default()
    }

    fn apply(
        &self,
        class: &str,
        properties: &mut IndexMap<Ustr, UnresolvedValue>,
        attributes: &mut Option<IndexMap<String, UnresolvedValue>>,
    ) {
        for (key, value) in properties.iter_mut() {
            if let Some(old) = self.values.properties.get(key) {
                if same_value(
                    old.clone().resolve(class, key),
                    value.clone().resolve(class, key),
                ) {
                    *value = old.clone();
                }
            }
        }
        for (key, value) in attributes
            .iter_mut()
            .flat_map(|attributes| attributes.iter_mut())
        {
            if let Some(old) = self.values.attributes.get(key) {
                if same_value(
                    old.clone().resolve_unambiguous(),
                    value.clone().resolve_unambiguous(),
                ) {
                    *value = old.clone();
                }
            }
        }
        self.order.apply(properties, attributes.as_mut());
    }
}

pub(super) fn existing_source_override(vfs: &Vfs, path: &Path) -> Option<UnresolvedValue> {
    ExistingMetadata::read(vfs, path)
        .values
        .properties
        .get(&rbx_dom_weak::ustr("Source"))
        .cloned()
}

fn same_value(old: anyhow::Result<Variant>, new: anyhow::Result<Variant>) -> bool {
    let (Ok(old), Ok(new)) = (old, new) else {
        return false;
    };
    // Keep old spellings only when they resolve to the exact native value and
    // need no normalization. JSON null cannot distinguish NaN from infinity.
    variant_eq_exact(&old, &new) && variant_eq_exact(&old, &normalize_json_variant(old.clone()))
}

impl ExistingKeyOrder {
    /// Reads key order from the syntax tree, since parsing into a JSON value
    /// sorts object keys.
    fn parse(text: &str) -> Option<Self> {
        use jsonc_parser::ast::Value;

        let parsed =
            jsonc_parser::parse_to_ast(text, &Default::default(), &Default::default()).ok()?;
        let Some(Value::Object(root)) = parsed.value else {
            return None;
        };
        let keys = |value: &Value| match value {
            Value::Object(object) => object
                .properties
                .iter()
                .map(|property| property.name.clone().into_string())
                .collect(),
            _ => Vec::new(),
        };
        let mut order = Self::default();
        for property in &root.properties {
            match property.name.clone().into_string().as_str() {
                "properties" => order.properties = keys(&property.value),
                "attributes" => order.attributes = keys(&property.value),
                _ => {}
            }
        }
        Some(order)
    }

    /// Sorts existing keys into their old positions and leaves new keys after
    /// them in the order they were produced.
    fn apply(
        &self,
        properties: &mut IndexMap<Ustr, UnresolvedValue>,
        attributes: Option<&mut IndexMap<String, UnresolvedValue>>,
    ) {
        let position = |keys: &[String], key: &str| {
            keys.iter()
                .position(|existing| existing == key)
                .unwrap_or(usize::MAX)
        };
        properties.sort_by_key(|key, _| position(&self.properties, key.as_str()));
        if let Some(attributes) = attributes {
            attributes.sort_by_key(|key, _| position(&self.attributes, key.as_str()));
        }
    }
}

/// A descendant stored inside its ancestor's `init.meta.json` instead of in
/// its own files. The fields mirror the children of a `.model.json` file.
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InlineInstance {
    pub class_name: Ustr,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,

    #[serde(default, skip_serializing_if = "IndexMap::is_empty")]
    pub properties: IndexMap<Ustr, UnresolvedValue>,

    #[serde(
        default,
        deserialize_with = "crate::json::deserialize_present",
        skip_serializing_if = "Option::is_none"
    )]
    pub attributes: Option<IndexMap<String, UnresolvedValue>>,

    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<InlineInstance>,
}

impl InlineInstance {
    fn into_snapshot(self, path: &Path) -> anyhow::Result<InstanceSnapshot> {
        let class_name = self.class_name;
        let name = self.name.unwrap_or_else(|| class_name.to_string());

        let mut properties = rbx_dom_weak::UstrMap::default();
        for (key, unresolved) in normalize_property_names(&class_name, self.properties) {
            let value = unresolved
                .resolve(&class_name, &key)
                .with_context(|| format!("error applying meta file {}", path.display()))?;
            properties.insert(key, value);
        }
        if let Some(authored) = self.attributes {
            let mut attributes = Attributes::new();
            for (key, unresolved) in authored {
                attributes.insert(key, unresolved.resolve_unambiguous()?);
            }
            properties.insert("Attributes".into(), attributes.into());
        }

        let children = self
            .children
            .into_iter()
            .map(|child| child.into_snapshot(path))
            .collect::<anyhow::Result<Vec<_>>>()?;

        Ok(InstanceSnapshot::new()
            .name(name)
            .class_name(class_name)
            .properties(properties)
            .children(children)
            .metadata(InstanceMetadata::new().specified_id(self.id.map(RojoRef::new))))
    }
}

/// Represents metadata in a sibling file with the same basename.
///
/// As an example, hello.meta.json next to hello.lua would allow assigning
/// additional metadata to the instance resulting from hello.lua.
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AdjacentMetadata {
    #[serde(rename = "$schema", skip_serializing_if = "Option::is_none")]
    pub(super) schema: Option<String>,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub ignore_unknown_instances: Option<bool>,

    /// The Instance's real name, for when its file name can't hold it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,

    #[serde(default, skip_serializing_if = "IndexMap::is_empty")]
    pub properties: IndexMap<Ustr, UnresolvedValue>,

    #[serde(
        default,
        deserialize_with = "crate::json::deserialize_present",
        skip_serializing_if = "Option::is_none"
    )]
    pub attributes: Option<IndexMap<String, UnresolvedValue>>,

    #[serde(skip)]
    pub path: PathBuf,
}

/// Renames the snapshot to the name stored in metadata, if there is one.
fn apply_name(name: &mut Option<String>, snapshot: &mut InstanceSnapshot) {
    if let Some(name) = name.take() {
        snapshot.name = name.into();
    }
}

impl AdjacentMetadata {
    /// Attempts to read a meta file for the provided path and name, and if
    /// one exists applies it.
    ///
    /// Also inserts the potential metadata paths into the snapshot's relevant
    /// paths for convenience purposes.
    pub fn read_and_apply_all(
        vfs: &Vfs,
        path: &Path,
        name: &str,
        snapshot: &mut InstanceSnapshot,
    ) -> anyhow::Result<()> {
        let meta_path_json = path.with_file_name(format!("{name}.meta.json"));
        let meta_path_jsonc = path.with_file_name(format!("{name}.meta.jsonc"));

        if let Some(meta_contents) = vfs.read(&meta_path_json).with_not_found()? {
            let mut metadata = Self::from_slice(&meta_contents, meta_path_json.clone())?;
            metadata.apply_all(snapshot)?;
        }

        if let Some(meta_contents) = vfs.read(&meta_path_jsonc).with_not_found()? {
            let mut metadata = Self::from_slice(&meta_contents, meta_path_json.clone())?;
            metadata.apply_all(snapshot)?;
        }

        // Rather than pushing these in the snapshot middleware, we can just do it here.
        snapshot.metadata.relevant_paths.push(meta_path_json);
        snapshot.metadata.relevant_paths.push(meta_path_jsonc);

        Ok(())
    }

    fn from_slice(slice: &[u8], path: PathBuf) -> anyhow::Result<Self> {
        let mut meta: Self = json::from_slice_with_context(slice, || {
            format!(
                "File contained malformed .meta.json data: {}",
                path.display()
            )
        })?;

        meta.path = path;
        Ok(meta)
    }

    /// Constructs an `AdjacentMetadata` from the provided snapshot, assuming it
    /// will be at the provided path.
    pub fn from_syncback_snapshot(
        snapshot: &SyncbackSnapshot,
        path: PathBuf,
    ) -> anyhow::Result<Option<Self>> {
        // TODO make this more granular.
        // I am breaking the cycle of bad TODOs. This is in reference to the fact
        // that right now, this will just not write any metadata at all for
        // project nodes, which is not always desirable. We should try to be
        // smarter about it.
        if let Some(old_inst) = snapshot.old_inst() {
            if let Some(source) = &old_inst.metadata().instigating_source {
                let source = source.path();
                if source != path && !snapshot.is_script_suffix_migration(&path) {
                    log::debug!(
                        "Instigating source for Instance is mismatched so its metadata is being skipped.\nPath: {}",
                        path.display()
                    );
                    return Ok(None);
                }
            }
        }

        let ignore_unknown_instances = snapshot
            .old_metadata()
            .map(|metadata| metadata.ignore_unknown_instances)
            .unwrap_or_default();

        let schema = snapshot
            .old_metadata()
            .and_then(|metadata| metadata.schema.clone());

        let class = &snapshot.new_inst().class;
        let (mut properties, mut attributes) = serialize_values(
            class,
            snapshot.get_path_filtered_properties(snapshot.new).unwrap(),
        );
        if let Some(parent) = path.parent() {
            let meta_path = parent.join(format!("{}.meta.json", snapshot.file_stem()));
            ExistingMetadata::read(snapshot.vfs(), &meta_path).apply(
                class,
                &mut properties,
                &mut attributes,
            );
        }

        let id = metadata_id(
            snapshot
                .old_metadata()
                .and_then(|metadata| metadata.specified_id.as_ref()),
            attributes.as_ref(),
        );

        Ok(Some(Self {
            ignore_unknown_instances: if ignore_unknown_instances {
                Some(true)
            } else {
                None
            },
            name: snapshot.name_override(),
            properties,
            attributes,
            path,
            id,
            schema,
        }))
    }

    pub fn apply_ignore_unknown_instances(&mut self, snapshot: &mut InstanceSnapshot) {
        if let Some(ignore) = self.ignore_unknown_instances.take() {
            snapshot.metadata.ignore_unknown_instances = ignore;
        }
    }

    pub fn apply_properties(&mut self, snapshot: &mut InstanceSnapshot) -> anyhow::Result<()> {
        let path = &self.path;

        for (key, unresolved) in
            normalize_property_names(&snapshot.class_name, std::mem::take(&mut self.properties))
        {
            let value = unresolved
                .resolve(&snapshot.class_name, &key)
                .with_context(|| format!("error applying meta file {}", path.display()))?;

            snapshot.properties.insert(key, value);
        }

        if let Some(authored) = self.attributes.take() {
            let mut attributes = Attributes::new();

            for (key, unresolved) in authored {
                let value = unresolved.resolve_unambiguous()?;
                attributes.insert(key, value);
            }

            snapshot
                .properties
                .insert("Attributes".into(), attributes.into());
        }

        Ok(())
    }

    fn apply_id(&mut self, snapshot: &mut InstanceSnapshot) -> anyhow::Result<()> {
        if self.id.is_some() && snapshot.metadata.specified_id.is_some() {
            anyhow::bail!(
                "cannot specify an ID using {} (instance has an ID from somewhere else)",
                self.path.display()
            );
        }
        if let Some(id) = self.id.take() {
            snapshot.metadata.specified_id = Some(RojoRef::new(id));
        }
        Ok(())
    }

    fn apply_schema(&mut self, snapshot: &mut InstanceSnapshot) -> anyhow::Result<()> {
        if self.schema.is_some() && snapshot.metadata.schema.is_some() {
            anyhow::bail!("cannot specify a schema using {} (instance has a schema from somewhere else. how did we get here?)", self.path.display());
        }
        if let Some(schema) = self.schema.take() {
            snapshot.metadata.schema = Some(schema);
        }
        Ok(())
    }

    pub fn apply_all(&mut self, snapshot: &mut InstanceSnapshot) -> anyhow::Result<()> {
        self.apply_ignore_unknown_instances(snapshot);
        apply_name(&mut self.name, snapshot);
        self.apply_properties(snapshot)?;
        self.apply_id(snapshot)?;
        self.apply_schema(snapshot)?;
        Ok(())
    }

    /// Returns whether the metadata is 'empty', meaning it doesn't have anything
    /// worth persisting in it. Specifically:
    ///
    /// - The number of properties and attributes is 0
    /// - `ignore_unknown_instances`, `id`, and `schema` are None
    /// - `name` is None
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.attributes.is_none()
            && self.properties.is_empty()
            && self.ignore_unknown_instances.is_none()
            && self.id.is_none()
            && self.schema.is_none()
            && self.name.is_none()
    }

    /// Returns what the metadata file at `path` should hold next to a model
    /// file whose root is named `name`. The model file stores the root's
    /// properties and attributes itself, so any that `existing` sets are
    /// dropped, or they would override the synced values when read back. Root
    /// identity and ignore behavior come from `metadata` even for fresh layouts;
    /// valid IDs in the model's attributes remain authoritative. No other source
    /// metadata is inherited. Returns `None` when nothing would be left to
    /// store, so the file shouldn't exist.
    pub fn for_model_root(
        existing: Option<&[u8]>,
        path: &Path,
        name: Option<String>,
        metadata: Option<&InstanceMetadata>,
        attributes: Option<&IndexMap<String, UnresolvedValue>>,
    ) -> anyhow::Result<Option<Vec<u8>>> {
        let mut meta = match existing {
            Some(contents) => Self::from_slice(contents, path.to_path_buf())?,
            None => Self {
                schema: None,
                id: None,
                ignore_unknown_instances: None,
                name: None,
                properties: IndexMap::new(),
                attributes: None,
                path: path.to_path_buf(),
            },
        };
        if let Some(metadata) = metadata {
            meta.id = metadata.specified_id.as_ref().map(ToString::to_string);
            meta.schema = metadata.schema.clone();
            // A fresh destination has no sidecar spelling to retain. False is the
            // reader's default, but an existing explicit false remains explicit.
            meta.ignore_unknown_instances = if metadata.ignore_unknown_instances {
                Some(true)
            } else {
                meta.ignore_unknown_instances.map(|_| false)
            };
        }
        let specified_id = meta.id.take().map(RojoRef::new);
        meta.id = metadata_id(specified_id.as_ref(), attributes);
        meta.name = name;
        meta.properties.clear();
        meta.attributes = None;
        if meta.is_empty() {
            return Ok(None);
        }
        let contents = json::to_vec_pretty(&meta).context("could not serialize metadata")?;
        Ok(Some(contents))
    }

    // TODO: Add method to allow selectively applying parts of metadata and
    // throwing errors if invalid parts are specified.
}

/// Identifies one direct child by its physical source, never by its native name.
/// An untagged enum with strict fields rejects both ambiguous and unknown selectors.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub(super) enum ChildSource {
    File { file: String },
    Inline { inline: usize },
}

/// Resolves a child's physical directory entry without changing its source or ownership.
/// A nested default project is discovered through its containing directory, even if
/// its root redirects elsewhere. Project nodes are declarations, not file entries.
pub(super) fn child_file_source(metadata: &InstanceMetadata, parent: &Path) -> Option<ChildSource> {
    let InstigatingSource::Path(path) = metadata.instigating_source.as_ref()? else {
        return None;
    };
    let entry = if metadata.middleware == Some(Middleware::Project)
        && path
            .file_name()
            .is_some_and(|name| DEFAULT_PROJECT_NAMES.iter().any(|default| name == *default))
        && path.parent()?.parent() == Some(parent)
    {
        path.parent()?
    } else {
        path.as_path()
    };
    if entry.parent() != Some(parent) {
        return None;
    }
    Some(ChildSource::File {
        file: entry.file_name()?.to_str()?.into(),
    })
}

fn deserialize_child_order<'de, D>(deserializer: D) -> Result<Vec<ChildSource>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let order = Vec::<ChildSource>::deserialize(deserializer)?;
    let mut seen = HashSet::new();
    for source in &order {
        if let ChildSource::File { file } = source {
            // Check both platforms' separators, even when reading on Unix. A
            // selector is one filename, not a path or a Windows stream name.
            if file.is_empty()
                || matches!(file.as_str(), "." | "..")
                || file.contains(['/', '\\', ':', '\0'])
            {
                return Err(serde::de::Error::custom(
                    "childOrder file selectors must be direct relative filenames",
                ));
            }
        }
        if !seen.insert(source) {
            return Err(serde::de::Error::custom(
                "childOrder must not contain duplicate source selectors",
            ));
        }
    }
    Ok(order)
}

/// Represents metadata that affects the instance resulting from the containing
/// folder.
///
/// This is always sourced from a file named init.meta.json.
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DirectoryMetadata {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub class_name: Option<Ustr>,

    #[serde(rename = "$schema", skip_serializing_if = "Option::is_none")]
    schema: Option<String>,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub ignore_unknown_instances: Option<bool>,

    /// The Instance's real name, for when its directory name can't hold it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,

    #[serde(default, skip_serializing_if = "IndexMap::is_empty")]
    pub properties: IndexMap<Ustr, UnresolvedValue>,

    #[serde(
        default,
        deserialize_with = "crate::json::deserialize_present",
        skip_serializing_if = "Option::is_none"
    )]
    pub attributes: Option<IndexMap<String, UnresolvedValue>>,

    /// Descendants written into this file instead of their own files. Without
    /// childOrder they follow children that come from files in the directory.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<InlineInstance>,

    /// Ordering only. Missing sources are ignored and unlisted children append
    /// in the reader's existing deterministic order.
    #[serde(
        default,
        deserialize_with = "deserialize_child_order",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub(super) child_order: Vec<ChildSource>,

    #[serde(skip)]
    pub path: PathBuf,
}

impl DirectoryMetadata {
    /// Attempts to read an `init.meta`` file for the provided path, and if
    /// one exists applies it.
    ///
    /// Also inserts the potential metadata paths into the snapshot's relevant
    /// paths for convenience purposes.
    pub fn read_and_apply_all(
        vfs: &Vfs,
        path: &Path,
        snapshot: &mut InstanceSnapshot,
    ) -> anyhow::Result<()> {
        let meta_path_json = path.join("init.meta.json");
        let meta_path_jsonc = path.join("init.meta.jsonc");

        if let Some(meta_contents) = vfs.read(&meta_path_json).with_not_found()? {
            let mut metadata = Self::from_slice(&meta_contents, meta_path_json.clone())?;
            metadata.apply_all(snapshot)?;
        }

        if let Some(meta_contents) = vfs.read(&meta_path_jsonc).with_not_found()? {
            let mut metadata = Self::from_slice(&meta_contents, meta_path_jsonc.clone())?;
            metadata.apply_all(snapshot)?;
        }

        // Rather than pushing these in the snapshot middleware, we can just do it here.
        snapshot.metadata.relevant_paths.push(meta_path_json);
        snapshot.metadata.relevant_paths.push(meta_path_jsonc);

        Ok(())
    }

    pub(super) fn from_slice(slice: &[u8], path: PathBuf) -> anyhow::Result<Self> {
        let mut meta: Self = json::from_slice_with_context(slice, || {
            format!(
                "File contained malformed init.meta.json data: {}",
                path.display()
            )
        })?;

        meta.path = path;
        Ok(meta)
    }

    /// Constructs a `DirectoryMetadata` from the provided snapshot, assuming it
    /// will be at the provided path.
    ///
    /// This function does not set `ClassName` manually as most uses won't
    /// want it set.
    pub fn from_syncback_snapshot(
        snapshot: &SyncbackSnapshot,
        path: PathBuf,
    ) -> anyhow::Result<Option<Self>> {
        // TODO make this more granular.
        // I am breaking the cycle of bad TODOs. This is in reference to the fact
        // that right now, this will just not write any metadata at all for
        // project nodes, which is not always desirable. We should try to be
        // smarter about it.
        if let Some(old_inst) = snapshot.old_inst() {
            if let Some(source) = &old_inst.metadata().instigating_source {
                let source = source.path();
                if source != path {
                    log::debug!(
                        "Instigating source for Instance is mismatched so its metadata is being skipped.\nPath: {}",
                        path.display()
                    );
                    return Ok(None);
                }
            }
        }

        let ignore_unknown_instances = snapshot
            .old_metadata()
            .map(|metadata| metadata.ignore_unknown_instances)
            .unwrap_or_default();

        let schema = snapshot
            .old_metadata()
            .and_then(|metadata| metadata.schema.clone());

        let class = &snapshot.new_inst().class;
        let (mut properties, mut attributes) = serialize_values(
            class,
            snapshot.get_path_filtered_properties(snapshot.new).unwrap(),
        );
        ExistingMetadata::read(snapshot.vfs(), &path.join("init.meta.json")).apply(
            class,
            &mut properties,
            &mut attributes,
        );

        let id = metadata_id(
            snapshot
                .old_metadata()
                .and_then(|metadata| metadata.specified_id.as_ref()),
            attributes.as_ref(),
        );

        let child_order = if snapshot.is_scoped() {
            // A property-only write does not own file-backed siblings. Keep
            // their selectors, including when only inline children were sent.
            let mut order = Vec::new();
            for extension in ["json", "jsonc"] {
                let meta_path = path.join(format!("init.meta.{extension}"));
                if let Some(contents) = snapshot.vfs().read(&meta_path).with_not_found()? {
                    order = Self::from_slice(&contents, meta_path)?.child_order;
                    break;
                }
            }
            order
        } else {
            super::dir::child_order_for_syncback(snapshot)?
        };

        Ok(Some(Self {
            ignore_unknown_instances: if ignore_unknown_instances {
                Some(true)
            } else {
                None
            },
            name: snapshot.name_override(),
            properties,
            attributes,
            children: Vec::new(),
            child_order,
            class_name: None,
            path,
            id,
            schema,
        }))
    }

    pub(super) fn from_child_order(
        snapshot: &SyncbackSnapshot,
        child_order: Vec<ChildSource>,
    ) -> anyhow::Result<Self> {
        // Do not copy project-owned values into a second owner. The directory writer
        // separately removes inline children once their materialization is validated.
        let (path, _) = metadata_write_path(snapshot.vfs(), &snapshot.path.join("init.meta.json"))?;
        let contents = snapshot.vfs().read(&path).with_not_found()?;
        let mut metadata =
            Self::from_slice(contents.as_deref().map_or(b"{}", |bytes| bytes), path)?;
        metadata.child_order = child_order;
        Ok(metadata)
    }

    pub fn apply_all(&mut self, snapshot: &mut InstanceSnapshot) -> anyhow::Result<()> {
        self.apply_ignore_unknown_instances(snapshot);
        apply_name(&mut self.name, snapshot);
        self.apply_class_name(snapshot)?;
        self.apply_properties(snapshot)?;
        self.apply_id(snapshot)?;
        self.apply_schema(snapshot)?;
        self.apply_children(snapshot)?;

        Ok(())
    }

    fn apply_children(&mut self, snapshot: &mut InstanceSnapshot) -> anyhow::Result<()> {
        let file_count = snapshot.children.len();
        for child in std::mem::take(&mut self.children) {
            snapshot.children.push(child.into_snapshot(&self.path)?);
        }
        if self.child_order.is_empty() {
            return Ok(());
        }

        let mut sources = HashMap::new();
        for (index, child) in snapshot.children.iter().take(file_count).enumerate() {
            if let Some(source) = self
                .path
                .parent()
                .and_then(|parent| child_file_source(&child.metadata, parent))
            {
                sources.insert(source, index);
            }
        }
        for (inline, index) in (file_count..snapshot.children.len()).enumerate() {
            sources.insert(ChildSource::Inline { inline }, index);
        }
        let indices = self.child_order_indices(&sources, snapshot.children.len());
        let mut children: Vec<_> = std::mem::take(&mut snapshot.children)
            .into_iter()
            .map(Some)
            .collect();
        for index in indices {
            snapshot.children.push(children[index].take().unwrap());
        }
        Ok(())
    }

    fn child_order_indices(
        &self,
        sources: &HashMap<ChildSource, usize>,
        count: usize,
    ) -> Vec<usize> {
        let mut remaining = vec![true; count];
        let mut indices = Vec::with_capacity(count);
        for source in &self.child_order {
            if let Some(&index) = sources.get(source) {
                if std::mem::replace(&mut remaining[index], false) {
                    indices.push(index);
                }
            }
        }
        // No name-based fallback here. A deleted source must not claim another
        // duplicate, and new files must remain members without a metadata edit.
        indices.extend((0..count).filter(|&index| remaining[index]));
        indices
    }

    /// Predicts only membership and ordering, without applying unrelated metadata values.
    pub(super) fn order_sources(&self, files: Vec<ChildSource>) -> Vec<ChildSource> {
        let sources: Vec<_> = files
            .into_iter()
            .chain((0..self.children.len()).map(|inline| ChildSource::Inline { inline }))
            .collect();
        let indices = sources
            .iter()
            .cloned()
            .enumerate()
            .map(|(index, source)| (source, index))
            .collect();
        self.child_order_indices(&indices, sources.len())
            .into_iter()
            .map(|index| sources[index].clone())
            .collect()
    }

    fn apply_class_name(&mut self, snapshot: &mut InstanceSnapshot) -> anyhow::Result<()> {
        if let Some(class_name) = self.class_name.take() {
            if snapshot.class_name != "Folder" {
                // TODO: Turn into error type
                return Err(format_err!(
                    "className in init.meta.json can only be specified if the \
                     affected directory would turn into a Folder instance."
                ));
            }

            snapshot.class_name = class_name;
        }

        Ok(())
    }

    fn apply_ignore_unknown_instances(&mut self, snapshot: &mut InstanceSnapshot) {
        if let Some(ignore) = self.ignore_unknown_instances.take() {
            snapshot.metadata.ignore_unknown_instances = ignore;
        }
    }

    fn apply_properties(&mut self, snapshot: &mut InstanceSnapshot) -> anyhow::Result<()> {
        let path = &self.path;

        for (key, unresolved) in
            normalize_property_names(&snapshot.class_name, std::mem::take(&mut self.properties))
        {
            let value = unresolved
                .resolve(&snapshot.class_name, &key)
                .with_context(|| format!("error applying meta file {}", path.display()))?;

            snapshot.properties.insert(key, value);
        }

        if let Some(authored) = self.attributes.take() {
            let mut attributes = Attributes::new();

            for (key, unresolved) in authored {
                let value = unresolved.resolve_unambiguous()?;
                attributes.insert(key, value);
            }

            snapshot
                .properties
                .insert("Attributes".into(), attributes.into());
        }

        Ok(())
    }

    fn apply_id(&mut self, snapshot: &mut InstanceSnapshot) -> anyhow::Result<()> {
        if self.id.is_some() && snapshot.metadata.specified_id.is_some() {
            anyhow::bail!(
                "cannot specify an ID using {} (instance has an ID from somewhere else)",
                self.path.display()
            );
        }
        snapshot.metadata.specified_id = self.id.take().map(RojoRef::new);
        Ok(())
    }

    fn apply_schema(&mut self, snapshot: &mut InstanceSnapshot) -> anyhow::Result<()> {
        if self.schema.is_some() && snapshot.metadata.schema.is_some() {
            anyhow::bail!("cannot specify a schema using {} (instance has a schema from somewhere else. how did we get here?)", self.path.display());
        }
        snapshot.metadata.schema = self.schema.take();
        Ok(())
    }
    /// Returns whether the metadata is 'empty', meaning it doesn't have anything
    /// worth persisting in it. Specifically:
    ///
    /// - The number of properties and attributes is 0
    /// - `ignore_unknown_instances`, `id`, and `schema` are None
    /// - `name` is None
    /// - `class_name` is either None or Some("Folder")
    /// - There are no inline children or child-order selectors
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.attributes.is_none()
            && self.properties.is_empty()
            && self.children.is_empty()
            && self.child_order.is_empty()
            && self.ignore_unknown_instances.is_none()
            && self.id.is_none()
            && self.schema.is_none()
            && self.name.is_none()
            && if let Some(class) = &self.class_name {
                class == "Folder"
            } else {
                true
            }
    }
}

/// Retrieves the meta file that should be applied for the provided directory,
/// if it exists.
pub fn dir_meta(vfs: &Vfs, path: &Path) -> anyhow::Result<Option<DirectoryMetadata>> {
    let meta_path = path.join("init.meta.json");

    if let Some(meta_contents) = vfs.read(&meta_path).with_not_found()? {
        let metadata = DirectoryMetadata::from_slice(&meta_contents, meta_path)?;
        Ok(Some(metadata))
    } else {
        Ok(None)
    }
}

/// Retrieves the meta file that should be applied for the provided file,
/// if it exists.
///
/// The `name` field should be the name the metadata should have.
pub fn file_meta(vfs: &Vfs, path: &Path, name: &str) -> anyhow::Result<Option<AdjacentMetadata>> {
    let mut meta_path = path.with_file_name(name);
    meta_path.set_extension("meta.json");

    if let Some(meta_contents) = vfs.read(&meta_path).with_not_found()? {
        let metadata = AdjacentMetadata::from_slice(&meta_contents, meta_path)?;
        Ok(Some(metadata))
    } else {
        Ok(None)
    }
}

#[cfg(test)]
mod test {
    use memofs::{InMemoryFs, VfsSnapshot};
    use rbx_dom_weak::ustr;

    use super::*;

    #[test]
    fn explicit_empty_attributes_survive_metadata_and_replace_inherited_values() {
        let inherited =
            Variant::Attributes([("Kept".into(), Variant::Bool(true))].into_iter().collect());
        for (contents, explicit) in [(r#"{}"#, false), (r#"{"attributes":{}}"#, true)] {
            let expected = if explicit {
                Variant::Attributes(Attributes::new())
            } else {
                inherited.clone()
            };
            let mut adjacent =
                AdjacentMetadata::from_slice(contents.as_bytes(), "/item.meta.json".into())
                    .unwrap();
            let mut directory =
                DirectoryMetadata::from_slice(contents.as_bytes(), "/init.meta.json".into())
                    .unwrap();
            assert_eq!(adjacent.is_empty(), !explicit);
            assert_eq!(directory.is_empty(), !explicit);
            assert_eq!(
                serde_json::to_value(&adjacent)
                    .unwrap()
                    .get("attributes")
                    .is_some(),
                explicit
            );
            assert_eq!(
                serde_json::to_value(&directory)
                    .unwrap()
                    .get("attributes")
                    .is_some(),
                explicit
            );
            let mut first = InstanceSnapshot::new().property("Attributes", inherited.clone());
            let mut second = first.clone();
            adjacent.apply_properties(&mut first).unwrap();
            directory.apply_properties(&mut second).unwrap();
            assert_eq!(first.properties[&ustr("Attributes")], expected);
            assert_eq!(second.properties[&ustr("Attributes")], expected);

            let mut inline =
                serde_json::json!({"className":"Folder","properties":{"Attributes":inherited}});
            if explicit {
                inline["attributes"] = serde_json::json!({});
            }
            let inline: InlineInstance = serde_json::from_value(inline).unwrap();
            assert_eq!(
                inline
                    .into_snapshot(Path::new("/init.meta.json"))
                    .unwrap()
                    .properties[&ustr("Attributes")],
                expected
            );
        }
        for invalid in [r#"{"attributes":null}"#, r#"{"attributes":[]}"#] {
            assert!(
                AdjacentMetadata::from_slice(invalid.as_bytes(), "/item.meta.json".into()).is_err()
            );
            assert!(
                DirectoryMetadata::from_slice(invalid.as_bytes(), "/init.meta.json".into())
                    .is_err()
            );
            let mut inline: serde_json::Value = serde_json::from_str(invalid).unwrap();
            inline["className"] = "Folder".into();
            assert!(serde_json::from_value::<InlineInstance>(inline).is_err());
        }
        let empty = Variant::Attributes(Attributes::new());
        let (_, absent) = serialize_values("Folder", []);
        let (_, authored) = serialize_values("Folder", [(ustr("Attributes"), &empty)]);
        assert!(absent.is_none());
        assert!(authored.unwrap().is_empty());
    }

    #[test]
    fn child_order_rejects_invalid_source_selectors() {
        for selector in [
            serde_json::json!({}),
            serde_json::json!({"file": "Twin.luau", "inline": 0}),
            serde_json::json!({"file": "Twin.luau", "extra": true}),
            serde_json::json!({"inline": -1}),
            serde_json::json!({"inline": 0.5}),
            serde_json::json!({"inline": "0"}),
            serde_json::json!({"file": ""}),
            serde_json::json!({"file": "."}),
            serde_json::json!({"file": ".."}),
            serde_json::json!({"file": "../Twin.luau"}),
            serde_json::json!({"file": "sub/Twin.luau"}),
            serde_json::json!({"file": "sub\\Twin.luau"}),
            serde_json::json!({"file": "/Twin.luau"}),
            serde_json::json!({"file": "C: Twin.luau"}),
            serde_json::json!({"file": "Twin\0.luau"}),
        ] {
            let value = serde_json::json!({"childOrder": [selector]});
            assert!(
                DirectoryMetadata::from_slice(
                    &serde_json::to_vec(&value).unwrap(),
                    "/src/init.meta.json".into(),
                )
                .is_err(),
                "Accepted invalid child order {value}"
            );
        }
        for selector in [
            serde_json::json!({"file": "Twin.luau"}),
            serde_json::json!({"inline": 0}),
        ] {
            let value = serde_json::json!({"childOrder": [selector.clone(), selector]});
            assert!(serde_json::from_value::<DirectoryMetadata>(value).is_err());
        }
    }

    #[test]
    fn child_order_interleaves_exact_sources_without_changing_membership() {
        let metadata = serde_json::json!({
            "$schema": "schema.json", "id": "root-id", "attributes": {"Custom": "kept"},
            "children": [
                {"className": "Folder", "name": "Twin", "id": "inline-id"},
                {"className": "Folder", "name": "Last"}
            ],
            "childOrder": [
                {"file": "missing.luau"}, {"inline": 1}, {"file": "Twin.__2.luau"},
                {"inline": 0}, {"file": "Twin.luau"}, {"inline": 99}
            ]
        });
        for removed in [false, true] {
            let mut children = vec![
                InstanceSnapshot::new().name("New").metadata(
                    InstanceMetadata::new().instigating_source(Path::new("/src/New.luau")),
                ),
                InstanceSnapshot::new().name("Twin").metadata(
                    InstanceMetadata::new().instigating_source(Path::new("/src/Twin.__2.luau")),
                ),
            ];
            if !removed {
                children.push(InstanceSnapshot::new().name("Twin").metadata(
                    InstanceMetadata::new().instigating_source(Path::new("/src/Twin.luau")),
                ));
            }
            let mut snapshot = InstanceSnapshot::new().children(children);
            let mut meta = DirectoryMetadata::from_slice(
                &serde_json::to_vec(&metadata).unwrap(),
                "/src/init.meta.json".into(),
            )
            .unwrap();
            meta.apply_all(&mut snapshot).unwrap();
            let names: Vec<&str> = snapshot
                .children
                .iter()
                .map(|child| child.name.as_ref())
                .collect();
            let expected = if removed {
                vec!["Last", "Twin", "Twin", "New"]
            } else {
                vec!["Last", "Twin", "Twin", "Twin", "New"]
            };
            assert_eq!(names, expected);
            assert_eq!(
                snapshot.children[1]
                    .metadata
                    .instigating_source
                    .as_ref()
                    .unwrap()
                    .path(),
                Path::new("/src/Twin.__2.luau")
            );
            assert_eq!(
                snapshot.children[2]
                    .metadata
                    .specified_id
                    .as_ref()
                    .unwrap()
                    .to_string(),
                "inline-id"
            );
            assert_eq!(snapshot.metadata.schema.as_deref(), Some("schema.json"));
            assert_eq!(
                snapshot.metadata.specified_id.as_ref().unwrap().to_string(),
                "root-id"
            );
            let Variant::Attributes(attributes) = &snapshot.properties[&ustr("Attributes")] else {
                panic!("Custom metadata attributes must survive ordering.");
            };
            assert_eq!(
                attributes.get("Custom"),
                Some(&Variant::String("kept".into()))
            );
        }
    }

    #[test]
    fn child_order_selects_nested_default_projects_by_directory() {
        use crate::{snapshot::InstanceContext, snapshot_middleware::snapshot_from_vfs};

        for default_name in DEFAULT_PROJECT_NAMES {
            for redirected in [false, true] {
                let project_path = Path::new("/Source/Zed").join(default_name);
                let mut project = serde_json::json!({
                    "name": "RenamedProject",
                    "tree": {
                        "$className": "Folder",
                        "$id": "nested-root",
                        "Authored": {"$className": "Folder", "$id": "authored-child"}
                    }
                });
                if redirected {
                    project["tree"]["$path"] = "/Payload".into();
                }
                let mut imfs = InMemoryFs::new();
                imfs.load_snapshot(
                    "/Source",
                    VfsSnapshot::dir([("Zed", VfsSnapshot::empty_dir())]),
                )
                .unwrap();
                imfs.load_snapshot("/Payload", VfsSnapshot::empty_dir())
                    .unwrap();
                imfs.load_snapshot(
                    &project_path,
                    VfsSnapshot::file(serde_json::to_vec(&project).unwrap()),
                )
                .unwrap();
                imfs.load_snapshot("/Source/Alpha.luau", VfsSnapshot::file("return 1"))
                    .unwrap();
                let vfs = Vfs::new(imfs);
                let context = InstanceContext::default();
                let before = snapshot_from_vfs(&context, &vfs, Path::new("/Source"))
                    .unwrap()
                    .unwrap();
                assert_eq!(before.children.len(), 2);
                assert_eq!(before.children[0].name, "Alpha");
                assert_eq!(before.children[1].name, "RenamedProject");
                let nested = &before.children[1];
                assert_eq!(nested.metadata.middleware, Some(Middleware::Project));
                assert_eq!(
                    nested.metadata.instigating_source,
                    Some(InstigatingSource::Path(project_path.clone()))
                );
                assert_eq!(
                    nested.metadata.specified_id.as_ref().unwrap().to_string(),
                    "nested-root"
                );
                assert_eq!(
                    nested
                        .metadata
                        .context
                        .served_projects
                        .0
                        .last()
                        .unwrap()
                        .file_location,
                    project_path
                );
                assert!(matches!(
                    &nested.children[0].metadata.instigating_source,
                    Some(InstigatingSource::ProjectNode { path, name, .. })
                        if path == &project_path && name == "Authored"
                ));
                if redirected {
                    assert!(nested
                        .metadata
                        .relevant_paths
                        .contains(&PathBuf::from("/Payload")));
                }
                vfs.write(
                    "/Source/init.meta.json",
                    r#"{"childOrder":[{"file":"Zed"},{"file":"Alpha.luau"}]}"#,
                )
                .unwrap();
                let after = snapshot_from_vfs(&context, &vfs, Path::new("/Source"))
                    .unwrap()
                    .unwrap();
                assert_eq!(after.children.len(), 2);
                // Compare entire subtrees so ordering cannot rewrite source, ownership,
                // project-node identity, authored IDs, or redirected root metadata.
                assert_eq!(after.children[0], before.children[1]);
                assert_eq!(after.children[1], before.children[0]);
                assert_eq!(after.metadata, before.metadata);
            }
        }
    }

    #[test]
    fn child_order_keeps_nondefault_projects_as_direct_file_selectors() {
        use crate::{snapshot::InstanceContext, snapshot_middleware::snapshot_from_vfs};

        for extension in ["json", "jsonc"] {
            let filename = format!("Zed.project.{extension}");
            let path = Path::new("/Source").join(&filename);
            let mut imfs = InMemoryFs::new();
            imfs.load_snapshot("/Source", VfsSnapshot::empty_dir())
                .unwrap();
            imfs.load_snapshot("/Source/Alpha.luau", VfsSnapshot::file("return 1"))
                .unwrap();
            imfs.load_snapshot(
                &path,
                VfsSnapshot::file(r#"{"name":"RenamedProject","tree":{"$className":"Folder"}}"#),
            )
            .unwrap();
            let vfs = Vfs::new(imfs);
            let context = InstanceContext::default();
            let before = snapshot_from_vfs(&context, &vfs, Path::new("/Source"))
                .unwrap()
                .unwrap();
            assert_eq!(before.children.len(), 2);
            assert_eq!(before.children[0].name, "Alpha");
            assert_eq!(before.children[1].name, "RenamedProject");
            assert_eq!(
                child_file_source(&before.children[1].metadata, Path::new("/Source")),
                Some(ChildSource::File {
                    file: filename.clone()
                })
            );
            vfs.write(
                "/Source/init.meta.json",
                serde_json::to_vec(&serde_json::json!({
                    "childOrder": [{"file": filename}, {"file": "Alpha.luau"}]
                }))
                .unwrap(),
            )
            .unwrap();
            let after = snapshot_from_vfs(&context, &vfs, Path::new("/Source"))
                .unwrap()
                .unwrap();
            assert_eq!(
                after.children,
                vec![before.children[1].clone(), before.children[0].clone()]
            );
        }
    }

    #[test]
    fn child_file_source_requires_a_direct_physical_entry() {
        let parent = Path::new("/Source");
        for (path, middleware, expected) in [
            ("/Source/Zed.luau", None, Some("Zed.luau")),
            ("/Source/Zed", Some(Middleware::Dir), Some("Zed")),
            (
                "/Source/default.project.json",
                Some(Middleware::Project),
                Some("default.project.json"),
            ),
            (
                "/Source/Zed/default.project.json",
                Some(Middleware::Project),
                Some("Zed"),
            ),
            (
                "/Source/Zed/default.project.jsonc",
                Some(Middleware::Project),
                Some("Zed"),
            ),
            ("/Source/Zed/default.project.json", None, None),
            (
                "/Source/Zed/default.project.jsonc",
                Some(Middleware::Json),
                None,
            ),
            (
                "/Other/Zed/default.project.json",
                Some(Middleware::Project),
                None,
            ),
            (
                "/Source/Deeper/Zed/default.project.jsonc",
                Some(Middleware::Project),
                None,
            ),
            (
                "/Source/Zed/other.project.json",
                Some(Middleware::Project),
                None,
            ),
            ("/Other/Zed.project.json", Some(Middleware::Project), None),
            (
                "/Source/Deeper/Zed.luau",
                Some(Middleware::ModuleScript),
                None,
            ),
        ] {
            let mut metadata = InstanceMetadata::new().instigating_source(Path::new(path));
            metadata.middleware = middleware;
            let before = metadata.clone();
            assert_eq!(
                child_file_source(&metadata, parent),
                expected.map(|file| ChildSource::File { file: file.into() }),
                "{path} with {middleware:?}"
            );
            assert_eq!(metadata, before);
        }
        assert_eq!(child_file_source(&InstanceMetadata::new(), parent), None);
        for path in [
            "/Source/Zed.project.json",
            "/Source/Zed/default.project.json",
            "/Source/Zed/default.project.jsonc",
            "/Other/default.project.json",
        ] {
            let metadata = InstanceMetadata::new()
                .middleware(Middleware::Project)
                .instigating_source(InstigatingSource::ProjectNode {
                    path: path.into(),
                    name: "Zed".into(),
                    node: serde_json::from_value(serde_json::json!({"$className": "Folder"}))
                        .unwrap(),
                    parent_class: Some("Folder".into()),
                });
            assert_eq!(child_file_source(&metadata, parent), None);
        }
    }

    #[test]
    fn child_order_absent_or_empty_preserves_legacy_append_order() {
        for value in [
            serde_json::json!({"children": [{"className": "Folder", "name": "Inline"}]}),
            serde_json::json!({"children": [{"className": "Folder", "name": "Inline"}], "childOrder": []}),
        ] {
            let mut meta: DirectoryMetadata = serde_json::from_value(value).unwrap();
            assert!(serde_json::to_value(&meta)
                .unwrap()
                .get("childOrder")
                .is_none());
            let mut snapshot =
                InstanceSnapshot::new().children(vec![InstanceSnapshot::new().name("File")]);
            meta.apply_all(&mut snapshot).unwrap();
            assert_eq!(snapshot.children[0].name, "File");
            assert_eq!(snapshot.children[1].name, "Inline");
        }
        let meta: DirectoryMetadata =
            serde_json::from_value(serde_json::json!({"childOrder": [{"inline": 0}]})).unwrap();
        assert!(!meta.is_empty());
        assert_eq!(
            serde_json::to_value(meta).unwrap()["childOrder"],
            serde_json::json!([{"inline": 0}])
        );
    }

    #[test]
    fn root_metadata_emptiness_includes_identity_and_schema() {
        for id in [false, true] {
            for schema in [false, true] {
                for ignore in [None, Some(false), Some(true)] {
                    let mut value = serde_json::json!({});
                    if id {
                        value["id"] = "owner".into();
                    }
                    if schema {
                        value["$schema"] = "schema.json".into();
                    }
                    if let Some(ignore) = ignore {
                        value["ignoreUnknownInstances"] = ignore.into();
                    }
                    let adjacent: AdjacentMetadata = serde_json::from_value(value.clone()).unwrap();
                    let directory: DirectoryMetadata =
                        serde_json::from_value(value.clone()).unwrap();
                    let empty = !id && !schema && ignore.is_none();
                    assert_eq!(adjacent.is_empty(), empty, "adjacent {value}");
                    assert_eq!(directory.is_empty(), empty, "directory {value}");
                }
            }
        }
    }

    #[test]
    fn model_to_empty_folder_relayout_keeps_root_only_metadata() {
        use crate::{serve_session::ServeSession, syncback::syncback_loop};
        use rbx_dom_weak::{InstanceBuilder, WeakDom};

        for extension in ["json", "jsonc"] {
            for bits in 0..8 {
                for ignore in [false, true] {
                    let temp = tempfile::tempdir().unwrap();
                    let vfs = Vfs::new_default().unwrap();
                    vfs.set_watch_enabled(false);
                    let project_path = temp.path().join("default.project.json");
                    vfs.write(&project_path, r#"{"name":"Test","tree":{"$path":"src"},"syncbackRules":{"instancesAsDirectories":true}}"#).unwrap();
                    vfs.create_dir_all(temp.path().join("src")).unwrap();
                    let old = WeakDom::new(
                        InstanceBuilder::new("DataModel")
                            .with_child(InstanceBuilder::new("Folder").with_name("Root")),
                    );
                    let mut model = Vec::new();
                    rbx_binary::to_writer(&mut model, &old, old.root().children()).unwrap();
                    vfs.write(temp.path().join("src/Root.rbxm"), model).unwrap();
                    let mut meta = serde_json::json!({});
                    if bits & 1 != 0 {
                        meta["id"] = "owner".into();
                    }
                    if bits & 2 != 0 {
                        meta["$schema"] = "schema.json".into();
                    }
                    if bits & 4 != 0 {
                        meta["ignoreUnknownInstances"] = ignore.into();
                    }
                    let old_sidecar = temp.path().join(format!("src/Root.meta.{extension}"));
                    vfs.write(&old_sidecar, serde_json::to_vec(&meta).unwrap())
                        .unwrap();
                    let session = ServeSession::new(vfs, &project_path).unwrap();
                    let incoming = WeakDom::new(
                        InstanceBuilder::new("Folder")
                            .with_child(InstanceBuilder::new("Folder").with_name("Root")),
                    );
                    let output = syncback_loop(
                        session.vfs(),
                        &mut session.tree(),
                        incoming,
                        session.root_project(),
                    )
                    .unwrap();
                    output.write_to_vfs(temp.path(), session.vfs()).unwrap();
                    assert!(!session.vfs().exists(&old_sidecar).unwrap());
                    let rebuilt = crate::snapshot_middleware::snapshot_from_vfs(
                        &crate::snapshot::InstanceContext::default(),
                        session.vfs(),
                        &temp.path().join("src/Root"),
                    )
                    .unwrap()
                    .unwrap();
                    assert_eq!(
                        rebuilt
                            .metadata
                            .specified_id
                            .as_ref()
                            .map(ToString::to_string),
                        (bits & 1 != 0).then(|| "owner".to_owned()),
                        "{extension} bits {bits} ignore {ignore}"
                    );
                    assert_eq!(
                        rebuilt.metadata.schema.as_deref(),
                        (bits & 2 != 0).then_some("schema.json")
                    );
                    assert_eq!(
                        rebuilt.metadata.ignore_unknown_instances,
                        bits & 4 != 0 && ignore
                    );
                    assert_eq!(rebuilt.class_name, "Folder");
                    assert!(rebuilt.children.is_empty());
                }
            }
        }
    }

    #[test]
    fn metadata_output_selects_one_format_and_clears_existing_values() {
        for path in ["/src/Twin.meta.json", "/src/Twin/init.meta.json"] {
            let path = Path::new(path);
            let jsonc = path.with_extension("jsonc");
            for files in 0..4 {
                for empty in [false, true] {
                    let mut imfs = InMemoryFs::new();
                    imfs.load_snapshot(path.parent().unwrap(), VfsSnapshot::empty_dir())
                        .unwrap();
                    for (bit, candidate) in [(1, path), (2, jsonc.as_path())] {
                        if files & bit != 0 {
                            imfs.load_snapshot(
                                candidate,
                                VfsSnapshot::file(r#"{"name":"Twin","attributes":{"Stale":1}}"#),
                            )
                            .unwrap();
                        }
                    }
                    let vfs = Vfs::new(imfs);
                    let mut output = FsSnapshot::new();
                    let metadata = if empty {
                        serde_json::json!({})
                    } else {
                        serde_json::json!({"name":"twin", "id":"owner",
                            "$schema":"schema.json", "ignoreUnknownInstances":true})
                    };
                    let result = write_metadata(&vfs, &mut output, path, &metadata, empty);
                    if files == 3 {
                        let error = result.unwrap_err();
                        assert!(error
                            .downcast_ref::<crate::syncback::OwnershipConflict>()
                            .is_some());
                        assert!(error.to_string().contains("Both"));
                        assert!(output.is_empty());
                        continue;
                    }
                    result.unwrap();
                    assert!(output.removed_paths().is_empty());
                    if files == 0 && empty {
                        assert!(output.is_empty());
                        continue;
                    }
                    let target = if files == 2 { jsonc.as_path() } else { path };
                    assert_eq!(output.added_files(), [target]);
                    output.write_to_vfs("/", &vfs).unwrap();
                    let mut snapshot = InstanceSnapshot::new().name("Twin");
                    if path.ends_with("init.meta.json") {
                        DirectoryMetadata::read_and_apply_all(
                            &vfs,
                            path.parent().unwrap(),
                            &mut snapshot,
                        )
                        .unwrap();
                    } else {
                        AdjacentMetadata::read_and_apply_all(
                            &vfs,
                            &path.with_extension("luau"),
                            "Twin",
                            &mut snapshot,
                        )
                        .unwrap();
                    }
                    assert_eq!(snapshot.name, if empty { "Twin" } else { "twin" });
                    assert!(!snapshot.properties.contains_key(&ustr("Attributes")));
                    assert_eq!(snapshot.metadata.ignore_unknown_instances, !empty);
                    assert_eq!(snapshot.metadata.specified_id.is_some(), !empty);
                    assert_eq!(snapshot.metadata.schema.is_some(), !empty);
                }
            }
        }
    }

    #[test]
    fn metadata_output_keeps_scoped_and_ignored_ownership() {
        use crate::{
            snapshot::RojoTree,
            snapshot_middleware::Middleware,
            syncback::{syncback_instance, validate_write_targets},
            Project,
        };
        use rbx_dom_weak::{InstanceBuilder, WeakDom};

        for (middleware, extension, class, property, value, initializer) in [
            (
                Middleware::ModuleScript,
                "luau",
                "ModuleScript",
                "Source",
                "return 1",
                false,
            ),
            (
                Middleware::ModuleScriptDir,
                "luau",
                "ModuleScript",
                "Source",
                "return 1",
                true,
            ),
            (
                Middleware::Text,
                "txt",
                "StringValue",
                "Value",
                "text",
                false,
            ),
            (
                Middleware::Csv,
                "csv",
                "LocalizationTable",
                "Contents",
                "[]",
                false,
            ),
            (
                Middleware::CsvDir,
                "csv",
                "LocalizationTable",
                "Contents",
                "[]",
                true,
            ),
        ] {
            for (dual, ignored) in [(false, false), (false, true), (true, false)] {
                let temp = tempfile::tempdir().unwrap();
                let vfs = Vfs::new_default().unwrap();
                vfs.set_watch_enabled(false);
                let project_path = temp.path().join("default.project.json");
                let mut project = serde_json::json!({"name":"Test","tree":{"$className":"Folder"}});
                if ignored {
                    project["syncbackRules"] =
                        serde_json::json!({"ignorePaths":["**/*.meta.jsonc"]});
                }
                vfs.write(&project_path, serde_json::to_vec(&project).unwrap())
                    .unwrap();
                let project = Project::load_exact(&vfs, &project_path, Some("Test")).unwrap();
                let path = temp.path().join(if initializer {
                    "Twin".to_owned()
                } else {
                    format!("Twin.{extension}")
                });
                let meta_path = if initializer {
                    vfs.create_dir_all(&path).unwrap();
                    path.join("init.meta.jsonc")
                } else {
                    temp.path().join("Twin.meta.jsonc")
                };
                let source = if initializer {
                    path.join(format!("init.{extension}"))
                } else {
                    path.clone()
                };
                vfs.write(
                    &source,
                    if extension == "csv" {
                        "Key,Source,Context,Example\n"
                    } else {
                        value
                    },
                )
                .unwrap();
                let original = r#"{"id":"owner","$schema":"schema.json","ignoreUnknownInstances":true,"attributes":{"Stale":1}}"#;
                vfs.write(&meta_path, original).unwrap();
                if dual {
                    vfs.write(meta_path.with_extension("json"), "{}").unwrap();
                }
                let mut root = InstanceSnapshot::new()
                    .name("Twin")
                    .class_name(class)
                    .property(ustr(property), value)
                    .metadata(
                        InstanceMetadata::new()
                            .middleware(middleware)
                            .instigating_source(path.clone())
                            .relevant_paths(vec![source.clone(), meta_path.clone()]),
                    );
                if initializer {
                    DirectoryMetadata::read_and_apply_all(&vfs, &path, &mut root).unwrap();
                } else {
                    AdjacentMetadata::read_and_apply_all(&vfs, &path, "Twin", &mut root).unwrap();
                }
                let tree = RojoTree::new(root);
                let incoming = WeakDom::new(
                    InstanceBuilder::new(class)
                        .with_name("Twin")
                        .with_property(property, value),
                );
                let result = syncback_instance(&vfs, &tree, &project, tree.get_root_id(), incoming);
                if dual {
                    assert!(result.err().unwrap().to_string().contains("Both"));
                    assert_eq!(vfs.read_to_string(&meta_path).unwrap().as_str(), original);
                    continue;
                }
                let output = result.unwrap();
                assert!(output.removed_paths().is_empty());
                assert!(!output
                    .added_files()
                    .contains(&meta_path.with_extension("json").as_path()));
                if ignored {
                    assert!(validate_write_targets(&project, &output).is_err());
                    assert_eq!(vfs.read_to_string(&meta_path).unwrap().as_str(), original);
                    continue;
                }
                validate_write_targets(&project, &output).unwrap();
                let expected =
                    FsSnapshot::capture_file_contents(&[source, meta_path.clone()], &vfs).unwrap();
                output
                    .write_single_file_to_vfs(temp.path(), &vfs, &expected)
                    .unwrap();
                let updated: serde_json::Value =
                    serde_json::from_slice(&vfs.read(&meta_path).unwrap()).unwrap();
                assert_eq!(updated["id"], "owner");
                assert_eq!(updated["$schema"], "schema.json");
                assert_eq!(updated["ignoreUnknownInstances"], true);
                assert!(updated.get("attributes").is_none());
            }
        }
    }

    #[test]
    fn model_root_metadata_keeps_only_what_the_model_cannot_hold() {
        let path = Path::new("/Model.meta.json");
        let renamed = |existing: Option<&str>, name: Option<&str>| {
            AdjacentMetadata::for_model_root(
                existing.map(str::as_bytes),
                path,
                name.map(str::to_owned),
                None,
                None,
            )
            .unwrap()
            .map(|contents| String::from_utf8(contents).unwrap())
        };

        // Nothing to store means no file at all.
        assert_eq!(renamed(None, None), None);
        assert_eq!(renamed(Some(r#"{ "name": "Old" }"#), None), None);

        let created = renamed(None, Some("New")).unwrap();
        assert!(created.contains(r#""name": "New""#), "{created}");

        // Values the model file stores are all that a sidecar loses.
        assert_eq!(
            renamed(
                Some(r#"{ "properties": { "Archivable": false }, "attributes": { "A": 1 } }"#),
                None
            ),
            None
        );

        // Every other field survives a new name and a removed one.
        let existing = r#"{
            "$schema": "schema.json",
            "id": "model",
            "ignoreUnknownInstances": true,
            "name": "Old",
            "properties": { "Archivable": false },
            "attributes": { "Amount": 1 }
        }"#;
        for name in [Some("New"), None] {
            let updated = renamed(Some(existing), name).unwrap();
            for kept in ["$schema", r#""id": "model""#, "ignoreUnknownInstances"] {
                assert!(updated.contains(kept), "{updated}");
            }
            for dropped in ["Old", "Archivable", "Amount"] {
                assert!(!updated.contains(dropped), "{updated}");
            }
            assert_eq!(
                updated.contains(r#""name": "New""#),
                name.is_some(),
                "{updated}"
            );
        }

        // The pure helper gives the same answer every time.
        assert_eq!(
            renamed(Some(existing), Some("New")),
            renamed(Some(existing), Some("New"))
        );
    }

    #[test]
    fn metadata_ids_defer_to_valid_attribute_ids() {
        let id = RojoRef::new("abc".into());
        let attributes_with =
            |value: UnresolvedValue| IndexMap::from([(REF_ID_ATTRIBUTE_NAME.to_owned(), value)]);

        // Attribute IDs are authoritative even when they replace the old metadata ID.
        let carried = [
            attributes_with(UnresolvedValue::FullyQualified(Variant::String(
                "abc".into(),
            ))),
            attributes_with(UnresolvedValue::Ambiguous(AmbiguousValue::String(
                "abc".into(),
            ))),
            attributes_with(UnresolvedValue::FullyQualified(Variant::String(
                "different".into(),
            ))),
            attributes_with(UnresolvedValue::Ambiguous(AmbiguousValue::String(
                "different".into(),
            ))),
            attributes_with(UnresolvedValue::FullyQualified(Variant::BinaryString(
                b"different".to_vec().into(),
            ))),
        ];
        for attributes in &carried {
            assert_eq!(metadata_id(Some(&id), Some(attributes)), None);
        }

        // Otherwise the ID has nowhere else to go, so it's kept.
        let elsewhere = [
            IndexMap::new(),
            attributes_with(UnresolvedValue::FullyQualified(Variant::Bool(true))),
            attributes_with(UnresolvedValue::FullyQualified(Variant::BinaryString(
                vec![0xff].into(),
            ))),
        ];
        for attributes in &elsewhere {
            assert_eq!(
                metadata_id(Some(&id), Some(attributes)).as_deref(),
                Some("abc")
            );
        }

        assert_eq!(metadata_id(None, Some(&carried[0])), None);
    }

    #[test]
    fn persistence_exact_metadata_spelling_does_not_restore_neighboring_components() {
        use rbx_dom_weak::types::{CFrame, Matrix3, Vector3};
        let old = Vector3::new(f32::from_bits(2.0_f32.to_bits() + 1), 3.0, 4.0);
        let new = Vector3::new(f32::from_bits(old.x.to_bits() + 1), 3.0, 4.0);
        for (old, new) in [
            (Variant::Vector3(old), Variant::Vector3(new)),
            (
                Variant::CFrame(CFrame::new(old, Matrix3::identity())),
                Variant::CFrame(CFrame::new(new, Matrix3::identity())),
            ),
        ] {
            assert!(!same_value(Ok(old.clone()), Ok(new.clone())));
            assert!(same_value(Ok(new.clone()), Ok(new)));
        }
        assert!(same_value(
            Ok(Variant::Float64(-f64::NAN)),
            Ok(Variant::Float64(f64::NAN))
        ));
        assert!(!same_value(
            Ok(Variant::Float64(f64::NAN)),
            Ok(Variant::Float64(f64::INFINITY))
        ));
    }

    #[test]
    fn existing_key_order_follows_the_file_including_jsonc() {
        let order = ExistingKeyOrder::parse(
            r#"{
                // Comments and trailing commas are allowed.
                "className": "Part",
                "properties": { "Locked": true, "Anchored": true, "Size": [1, 2, 3], },
                "attributes": { "Zeta": 1, "Alpha": 2 },
            }"#,
        )
        .unwrap();
        assert_eq!(order.properties, ["Locked", "Anchored", "Size"]);
        assert_eq!(order.attributes, ["Zeta", "Alpha"]);

        assert_eq!(
            ExistingKeyOrder::parse(r#"{ "className": "Folder" }"#),
            Some(ExistingKeyOrder::default())
        );
        assert_eq!(ExistingKeyOrder::parse("[]"), None);
        assert_eq!(ExistingKeyOrder::parse("{ not json"), None);
    }

    #[test]
    fn existing_key_order_keeps_old_keys_in_place_and_new_keys_last() {
        let order = ExistingKeyOrder {
            properties: vec!["Locked".into(), "Anchored".into()],
            attributes: vec!["Zeta".into(), "Alpha".into()],
        };
        let mut properties: IndexMap<Ustr, UnresolvedValue> =
            ["Size", "Anchored", "Color", "Locked"]
                .into_iter()
                .map(|key| {
                    (
                        ustr(key),
                        UnresolvedValue::from_variant_unambiguous(Variant::Bool(true)),
                    )
                })
                .collect();
        let mut attributes: IndexMap<String, UnresolvedValue> = ["Alpha", "New", "Zeta"]
            .into_iter()
            .map(|key| {
                (
                    key.to_owned(),
                    UnresolvedValue::from_variant_unambiguous(Variant::Bool(true)),
                )
            })
            .collect();

        order.apply(&mut properties, Some(&mut attributes));

        let property_keys: Vec<_> = properties.keys().map(|key| key.as_str()).collect();
        let attribute_keys: Vec<_> = attributes.keys().map(String::as_str).collect();
        assert_eq!(property_keys, ["Locked", "Anchored", "Size", "Color"]);
        assert_eq!(attribute_keys, ["Zeta", "Alpha", "New"]);
    }

    /// Returns every ordering of `items`, standing in for the orders a hash
    /// map can iterate in.
    fn permutations<T: Clone>(items: &[T]) -> Vec<Vec<T>> {
        if items.len() <= 1 {
            return vec![items.to_vec()];
        }
        let mut result = Vec::new();
        for index in 0..items.len() {
            let mut rest = items.to_vec();
            let first = rest.remove(index);
            for mut tail in permutations(&rest) {
                tail.insert(0, first.clone());
                result.push(tail);
            }
        }
        result
    }

    #[test]
    fn serialized_values_are_sorted_whatever_the_input_order() {
        let mut attrs = Attributes::new();
        attrs.insert("Zeta".into(), Variant::Bool(true));
        attrs.insert("Alpha".into(), Variant::Bool(true));
        let attrs = Variant::Attributes(attrs);
        let anchored = Variant::Bool(true);
        let transparency = Variant::Float32(0.5);
        let texture_content = Variant::String("a".into());
        let texture_pack_content = Variant::String("b".into());
        let values = [
            (ustr("Transparency"), &transparency),
            (ustr("TexturePackContent"), &texture_pack_content),
            (ustr("Attributes"), &attrs),
            (ustr("TextureContent"), &texture_content),
            (ustr("Anchored"), &anchored),
        ];

        let orderings = permutations(&values);
        assert_eq!(orderings.len(), 120, "every ordering of five values");
        for ordering in orderings {
            let (properties, attributes) = serialize_values("Part", ordering);
            let attributes = attributes.unwrap();
            let property_keys: Vec<_> = properties.keys().map(|key| key.as_str()).collect();
            let attribute_keys: Vec<_> = attributes.keys().map(String::as_str).collect();
            assert_eq!(
                property_keys,
                [
                    "Anchored",
                    "TextureContent",
                    "TexturePackContent",
                    "Transparency"
                ]
            );
            assert_eq!(attribute_keys, ["Alpha", "Zeta"]);
        }
    }

    #[test]
    fn new_keys_follow_existing_keys_in_sorted_order() {
        let order = ExistingKeyOrder {
            properties: vec!["Locked".into(), "Anchored".into()],
            attributes: Vec::new(),
        };
        let value = Variant::Bool(true);
        let names = ["Size", "Anchored", "Color", "Locked"];
        for ordering in permutations(&names) {
            let (mut properties, mut attributes) = serialize_values(
                "Part",
                ordering.into_iter().map(|name| (ustr(name), &value)),
            );
            order.apply(&mut properties, attributes.as_mut());
            let property_keys: Vec<_> = properties.keys().map(|key| key.as_str()).collect();
            assert_eq!(property_keys, ["Locked", "Anchored", "Color", "Size"]);
        }
    }

    #[test]
    fn directory_class_name_serializes_first() {
        let metadata = DirectoryMetadata {
            class_name: Some(ustr("AudioListener")),
            schema: Some("https://example.invalid/schema.json".into()),
            id: None,
            ignore_unknown_instances: None,
            name: None,
            properties: IndexMap::new(),
            attributes: None,
            children: Vec::new(),
            child_order: Vec::new(),
            path: PathBuf::new(),
        };
        let serialized = crate::json::to_string_pretty(&metadata).unwrap();
        assert!(serialized.starts_with("{\n    \"className\": \"AudioListener\""));
        assert!(serialized.contains("\n    \"$schema\":"));
    }

    #[test]
    fn adjacent_read_json() {
        let mut imfs = InMemoryFs::new();
        imfs.load_snapshot(
            "/foo/bar.meta.json",
            VfsSnapshot::file(r#"{"id": "manually specified"}"#),
        )
        .unwrap();

        let vfs = Vfs::new(imfs);
        let path = Path::new("/foo/bar.rojo");
        let mut snapshot = InstanceSnapshot::new();

        AdjacentMetadata::read_and_apply_all(&vfs, path, "bar", &mut snapshot).unwrap();

        insta::assert_yaml_snapshot!(snapshot);
    }

    #[test]
    fn adjacent_read_jsonc() {
        let mut imfs = InMemoryFs::new();
        imfs.load_snapshot(
            "/foo/bar.meta.jsonc",
            VfsSnapshot::file(r#"{"id": "manually specified"}"#),
        )
        .unwrap();

        let vfs = Vfs::new(imfs);
        let path = Path::new("/foo/bar.rojo");
        let mut snapshot = InstanceSnapshot::new();

        AdjacentMetadata::read_and_apply_all(&vfs, path, "bar", &mut snapshot).unwrap();

        insta::assert_yaml_snapshot!(snapshot);
    }

    #[test]
    fn directory_read_json() {
        let mut imfs = InMemoryFs::new();
        imfs.load_snapshot(
            "/foo/init.meta.json",
            VfsSnapshot::file(r#"{"id": "manually specified"}"#),
        )
        .unwrap();

        let vfs = Vfs::new(imfs);
        let path = Path::new("/foo/");
        let mut snapshot = InstanceSnapshot::new();

        DirectoryMetadata::read_and_apply_all(&vfs, path, &mut snapshot).unwrap();

        insta::assert_yaml_snapshot!(snapshot);
    }

    #[test]
    fn directory_read_jsonc() {
        let mut imfs = InMemoryFs::new();
        imfs.load_snapshot(
            "/foo/init.meta.jsonc",
            VfsSnapshot::file(r#"{"id": "manually specified"}"#),
        )
        .unwrap();

        let vfs = Vfs::new(imfs);
        let path = Path::new("/foo/");
        let mut snapshot = InstanceSnapshot::new();

        DirectoryMetadata::read_and_apply_all(&vfs, path, &mut snapshot).unwrap();

        insta::assert_yaml_snapshot!(snapshot);
    }
}
