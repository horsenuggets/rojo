//! Document-level data must travel beside the DOM, never as an instance property.

use anyhow::{ensure, Context};
use rbx_dom_weak::WeakDom;
use serde::{Deserialize, Serialize};

const MAX_METADATA_BYTES: usize = 256 * 1024 * 1024;

/// Ordered UTF-8 key/value pairs. An empty value is a present, empty META chunk;
/// `None` on its owner means that the chunk was absent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "Vec<[String; 2]>", into = "Vec<[String; 2]>")]
pub struct NativeDocumentMetadata(Vec<[String; 2]>);

impl TryFrom<Vec<[String; 2]>> for NativeDocumentMetadata {
    type Error = anyhow::Error;

    fn try_from(entries: Vec<[String; 2]>) -> anyhow::Result<Self> {
        let mut size = 4_usize;
        for [key, value] in &entries {
            size = size
                .checked_add(8)
                .and_then(|size| size.checked_add(key.len()))
                .and_then(|size| size.checked_add(value.len()))
                .context("Native document metadata length overflowed")?;
            ensure!(
                size <= MAX_METADATA_BYTES,
                "Native document metadata exceeds the size limit."
            );
        }
        Ok(Self(entries))
    }
}

impl From<NativeDocumentMetadata> for Vec<[String; 2]> {
    fn from(value: NativeDocumentMetadata) -> Self {
        value.0
    }
}

impl NativeDocumentMetadata {
    pub(crate) fn entries(&self) -> &[[String; 2]] {
        &self.0
    }
}

/// The metadata belongs to this serialization document, not its root instance.
#[derive(Debug)]
pub struct NativeDocument {
    pub dom: WeakDom,
    pub metadata: Option<NativeDocumentMetadata>,
}

impl NativeDocument {
    pub fn without_metadata(dom: WeakDom) -> Self {
        Self {
            dom,
            metadata: None,
        }
    }

    pub fn from_binary(bytes: &[u8]) -> anyhow::Result<Self> {
        let metadata = crate::cli::read_upload_document_metadata(bytes)?;
        let dom = rbx_binary::from_reader(bytes).context("Could not decode native document")?;
        Ok(Self { dom, metadata })
    }
}

/// XML's decoder discards Meta elements. Use its XML event parser, including
/// namespace and encoding handling, to refuse them before returning a bare DOM.
pub(crate) fn ensure_xml_without_metadata(bytes: &[u8]) -> anyhow::Result<()> {
    for event in xml::reader::EventReader::new(bytes) {
        if let xml::reader::XmlEvent::StartElement { name, .. } =
            event.context("Could not inspect XML document metadata")?
        {
            ensure!(
                name.local_name != "Meta",
                "XML document metadata cannot be preserved by this conversion."
            );
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn metadata_json_preserves_order_duplicate_keys_and_empty_presence() {
        let source = r#"[["same","first"],["é","\u0000\r\n"],["same","last"]]"#;
        let metadata: NativeDocumentMetadata = serde_json::from_str(source).unwrap();
        assert_eq!(metadata.entries()[0], ["same", "first"]);
        assert_eq!(metadata.entries()[2], ["same", "last"]);
        let encoded = serde_json::to_vec(&metadata).unwrap();
        assert_eq!(
            serde_json::from_slice::<NativeDocumentMetadata>(&encoded).unwrap(),
            metadata
        );
        let empty: Option<NativeDocumentMetadata> = serde_json::from_str("[]").unwrap();
        assert!(empty.unwrap().entries().is_empty());
        assert!(serde_json::from_str::<NativeDocumentMetadata>(r#"{"key":"value"}"#).is_err());
    }

    #[test]
    fn metadata_only_snapshot_edits_and_removal_are_observable() {
        use crate::snapshot::{apply_patch_set, compute_patch_set};
        use memofs::Vfs;
        let vfs = Vfs::new(memofs::InMemoryFs::new());
        vfs.set_watch_enabled(false);
        vfs.create_dir_all("/project").unwrap();
        let path = std::path::Path::new("/project/test.project.json");
        vfs.write(path, r#"{"name":"Test","tree":{"$className":"Folder"}}"#)
            .unwrap();
        let context = crate::InstanceContext::default();
        let initial = crate::snapshot_from_vfs(&context, &vfs, path)
            .unwrap()
            .unwrap();
        let mut tree = crate::RojoTree::new(initial);
        for metadata in [
            Some(Vec::new()),
            Some(vec![["key".to_owned(), "value".to_owned()]]),
            None,
        ] {
            let mut project = serde_json::json!({"name":"Test","tree":{"$className":"Folder"}});
            if let Some(entries) = &metadata {
                project["nativeDocumentMetadata"] = serde_json::to_value(entries).unwrap();
            }
            vfs.write(path, serde_json::to_vec(&project).unwrap())
                .unwrap();
            let snapshot = crate::snapshot_from_vfs(&context, &vfs, path).unwrap();
            let root = tree.get_root_id();
            let patch = compute_patch_set(snapshot, &tree, root);
            assert_ne!(patch, crate::snapshot::PatchSet::new());
            apply_patch_set(&mut tree, patch);
            assert_eq!(
                tree.root()
                    .metadata()
                    .native_document_metadata
                    .as_ref()
                    .map(|value| value.entries()),
                metadata.as_deref()
            );
        }
    }

    #[test]
    fn xml_metadata_is_refused_without_confusing_comments_or_text() {
        for xml in [
            r#"<roblox><Meta name="key">value</Meta></roblox>"#,
            r#"<roblox><Meta name="key"/></roblox>"#,
            r#"<roblox xmlns:x="urn:test"><x:Meta name="key"/></roblox>"#,
        ] {
            assert!(ensure_xml_without_metadata(xml.as_bytes()).is_err());
        }
        for xml in [
            r#"<roblox><!-- <Meta name="key"/> --></roblox>"#,
            r#"<roblox><string>&lt;Meta name="key"/&gt;</string></roblox>"#,
        ] {
            ensure_xml_without_metadata(xml.as_bytes()).unwrap();
        }
        assert!(ensure_xml_without_metadata(b"<roblox>").is_err());
    }
}
