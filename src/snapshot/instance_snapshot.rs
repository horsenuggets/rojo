//! Defines the structure of an instance snapshot.

use std::borrow::Cow;

use rbx_dom_weak::{
    types::{Ref, Variant},
    ustr, AHashMap, HashMapExt as _, Instance, Ustr, UstrMap, WeakDom,
};
use serde::{Deserialize, Serialize};

use super::InstanceMetadata;

/// A lightweight description of what an instance should look like.
///
// Possible future improvements:
// - Use refcounted/interned strings
// - Replace use of Variant with a sum of Variant + borrowed value
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InstanceSnapshot {
    /// A temporary ID applied to the snapshot that's used for Ref properties.
    pub snapshot_id: Ref,

    /// Rojo-specific metadata associated with the instance.
    pub metadata: InstanceMetadata,

    /// Watched physical ownership is server bookkeeping, not semantic metadata.
    #[serde(skip)]
    pub(crate) source_identity: Option<memofs::FileIdentity>,

    /// Correpsonds to the Name property of the instance.
    pub name: Cow<'static, str>,

    /// Corresponds to the ClassName property of the instance.
    pub class_name: Ustr,

    /// All other properties of the instance, weakly-typed.
    pub properties: UstrMap<Variant>,

    /// The children of the instance represented as more snapshots.
    ///
    /// Order is relevant for Roblox instances!
    pub children: Vec<InstanceSnapshot>,
}

// Native observations must not change snapshot or containing PatchSet equality.
impl PartialEq for InstanceSnapshot {
    fn eq(&self, other: &Self) -> bool {
        self.snapshot_id == other.snapshot_id
            && self.metadata == other.metadata
            && self.name == other.name
            && self.class_name == other.class_name
            && self.properties == other.properties
            && self.children == other.children
    }
}

impl InstanceSnapshot {
    pub fn new() -> Self {
        Self {
            snapshot_id: Ref::none(),
            metadata: InstanceMetadata::default(),
            source_identity: None,
            name: Cow::Borrowed("DEFAULT"),
            class_name: ustr("DEFAULT"),
            properties: UstrMap::new(),
            children: Vec::new(),
        }
    }

    pub fn name(self, name: impl Into<String>) -> Self {
        Self {
            name: Cow::Owned(name.into()),
            ..self
        }
    }

    pub fn class_name<S: Into<Ustr>>(self, class_name: S) -> Self {
        Self {
            class_name: class_name.into(),
            ..self
        }
    }

    pub fn property<K, V>(mut self, key: K, value: V) -> Self
    where
        K: Into<Ustr>,
        V: Into<Variant>,
    {
        self.properties.insert(key.into(), value.into());
        self
    }

    pub fn properties(self, properties: impl Into<UstrMap<Variant>>) -> Self {
        Self {
            properties: properties.into(),
            ..self
        }
    }

    pub fn children(self, children: impl Into<Vec<Self>>) -> Self {
        Self {
            children: children.into(),
            ..self
        }
    }

    pub fn snapshot_id(self, snapshot_id: Ref) -> Self {
        Self {
            snapshot_id,
            ..self
        }
    }

    pub fn metadata(self, metadata: impl Into<InstanceMetadata>) -> Self {
        Self {
            metadata: metadata.into(),
            ..self
        }
    }

    /// Converts a decoded native container before authored adjacent metadata is applied.
    /// Native serializers replace references outside the container with null. A matching
    /// portable target marker carries that reference instead, so omit only its transport
    /// placeholder. Project, metadata, JSON and patch nulls never pass this boundary.
    #[profiling::function]
    pub fn from_tree(tree: WeakDom, id: Ref) -> Self {
        let (_, mut raw_tree) = tree.into_raw();
        Self::from_raw_tree(&mut raw_tree, id)
    }

    fn from_raw_tree(raw_tree: &mut AHashMap<Ref, Instance>, id: Ref) -> Self {
        let instance = raw_tree
            .remove(&id)
            .expect("instance did not exist in tree");

        let children = instance
            .children()
            .iter()
            .map(|&id| Self::from_raw_tree(raw_tree, id))
            .collect();

        let mut properties = instance.properties.into_inner();
        if let Some(Variant::Attributes(attributes)) = properties.get(&ustr("Attributes")) {
            let transport_nulls: Vec<_> = attributes
                .iter()
                .filter_map(|(name, value)| {
                    let property = name.strip_prefix(crate::REF_POINTER_ATTRIBUTE_PREFIX)?;
                    let valid_marker = match value {
                        Variant::String(_) => true,
                        Variant::BinaryString(value) => std::str::from_utf8(value.as_ref()).is_ok(),
                        _ => false,
                    };
                    (valid_marker
                        && matches!(properties.get(&ustr(property)), Some(Variant::Ref(target)) if target.is_none()))
                    .then(|| ustr(property))
                })
                .collect();
            for property in transport_nulls {
                properties.remove(&property);
            }
        }

        Self {
            snapshot_id: id,
            metadata: InstanceMetadata::default(),
            source_identity: None,
            name: Cow::Owned(instance.name),
            class_name: instance.class,
            properties,
            children,
        }
    }
}

impl Default for InstanceSnapshot {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod test {
    use super::*;
    use crate::{
        snapshot::{apply_patch_set, compute_patch_set, PatchSet, PatchUpdate, RojoTree},
        RojoRef,
    };
    use rbx_dom_weak::{types::Attributes, InstanceBuilder};

    #[test]
    fn native_boundary_removes_only_null_refs_with_valid_matching_markers() {
        for marker in [
            None,
            Some(Variant::Bool(true)),
            Some(Variant::BinaryString(vec![0xff].into())),
            Some(Variant::String("target".into())),
            Some(Variant::BinaryString(b"target".to_vec().into())),
        ] {
            let valid = matches!(&marker, Some(Variant::String(_)))
                || matches!(&marker, Some(Variant::BinaryString(bytes)) if std::str::from_utf8(bytes.as_ref()).is_ok());
            for value in [
                Variant::Ref(Ref::none()),
                Variant::Ref(Ref::new()),
                Variant::String("kept".into()),
            ] {
                let mut attributes = Attributes::new();
                if let Some(marker) = &marker {
                    attributes.insert("Rojo_Target_Value".into(), marker.clone());
                }
                attributes.insert(
                    "Rojo_Target_Missing".into(),
                    Variant::String("target".into()),
                );
                let dom = WeakDom::new(
                    InstanceBuilder::new("ObjectValue")
                        .with_property("Value", value.clone())
                        .with_property("Other", Ref::none())
                        .with_property("Attributes", attributes.clone()),
                );
                let id = dom.root_ref();
                let snapshot = InstanceSnapshot::from_tree(dom, id);
                let transport = valid && matches!(&value, Variant::Ref(target) if target.is_none());
                assert_eq!(
                    snapshot.properties.get(&ustr("Value")),
                    (!transport).then_some(&value)
                );
                assert_eq!(
                    snapshot.properties.get(&ustr("Other")),
                    Some(&Variant::Ref(Ref::none()))
                );
                assert!(!snapshot.properties.contains_key(&ustr("Missing")));
                assert_eq!(
                    snapshot.properties.get(&ustr("Attributes")),
                    Some(&Variant::Attributes(attributes))
                );
            }
        }
    }

    #[test]
    fn native_transport_links_survive_incremental_updates_but_authored_nulls_do_not_resurrect() {
        for binary in [false, true] {
            let native = || {
                let mut attributes = Attributes::new();
                attributes.insert(
                    "Rojo_Target_Value".into(),
                    if binary {
                        Variant::BinaryString(b"target".to_vec().into())
                    } else {
                        Variant::String("target".into())
                    },
                );
                let dom = WeakDom::new(
                    InstanceBuilder::new("ObjectValue")
                        .with_name("Owner")
                        .with_property("Attributes", attributes)
                        .with_property("Value", Ref::none()),
                );
                let id = dom.root_ref();
                InstanceSnapshot::from_tree(dom, id)
            };
            let mut tree = RojoTree::new(InstanceSnapshot::new().name("Root"));
            let root = tree.get_root_id();
            let target = tree.insert_instance(root, InstanceSnapshot::new().name("Target"));
            tree.set_specified_id(target, RojoRef::new("target".into()));
            let owner = tree.insert_instance(root, native());
            for clear in [false, true, false, true] {
                let mut snapshot = native().property("Archivable", false);
                if clear {
                    snapshot
                        .properties
                        .insert(ustr("Value"), Variant::Ref(Ref::none()));
                }
                let patch = compute_patch_set(Some(snapshot.clone()), &tree, owner);
                apply_patch_set(&mut tree, patch);
                assert_eq!(
                    tree.get_instance(owner)
                        .unwrap()
                        .properties()
                        .get(&ustr("Value")),
                    Some(&Variant::Ref(if clear { Ref::none() } else { target }))
                );
                assert_eq!(
                    compute_patch_set(Some(snapshot), &tree, owner),
                    PatchSet::new()
                );
                apply_patch_set(
                    &mut tree,
                    PatchSet {
                        updated_instances: vec![PatchUpdate {
                            id: owner,
                            changed_name: Some("Renamed".into()),
                            changed_class_name: None,
                            changed_parent: None,
                            changed_properties: UstrMap::new(),
                            changed_metadata: None,
                        }],
                        ..PatchSet::new()
                    },
                );
                assert_eq!(
                    tree.get_instance(owner)
                        .unwrap()
                        .properties()
                        .get(&ustr("Value")),
                    Some(&Variant::Ref(if clear { Ref::none() } else { target }))
                );
            }
        }
    }
}
