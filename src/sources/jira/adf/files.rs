use crate::{
    domain::Attachment,
    sources::jira::adf::{attr, children, kind},
};
use serde_json::Value;
use std::{
    cell::RefCell,
    collections::{BTreeSet, HashMap},
};

/// A ticket's attachments, for the media nodes in its description and
/// comments, and which of them the converted text refers to
#[derive(Debug, Default)]
pub struct Files {
    attachments: Vec<Attachment>,
    /// Attachment id by Media Services file id, for the attachments whose
    /// media id is known
    by_media_id: HashMap<String, String>,
    /// Indexes into `attachments` that the text refers to
    used: RefCell<BTreeSet<usize>>,
}

impl Files {
    #[must_use]
    pub fn new(attachments: Vec<Attachment>, by_media_id: HashMap<String, String>) -> Self {
        Self {
            attachments,
            by_media_id,
            used: RefCell::default(),
        }
    }

    /// The attachments the converted text refers to, in the ticket's order
    #[must_use]
    pub fn into_used(self) -> Vec<Attachment> {
        let used = self.used.into_inner();
        self.attachments
            .into_iter()
            .enumerate()
            .filter_map(|(index, attachment)| used.contains(&index).then_some(attachment))
            .collect()
    }

    /// The attachment a `media` or `mediaInline` node shows. The Media
    /// Services id is exact when known. Otherwise `alt`, which Jira sets to
    /// the file name, picks the newest attachment of that name.
    pub(super) fn find(&self, node: &Value) -> Option<&Attachment> {
        if attr(node, "type").is_some_and(|kind| kind != "file") {
            return None;
        }
        let by_id = attr(node, "id")
            .and_then(|media_id| self.by_media_id.get(media_id))
            .and_then(|id| self.attachments.iter().position(|file| file.id == *id));
        let index = by_id.or_else(|| {
            let alt = attr(node, "alt")?;
            self.attachments
                .iter()
                .enumerate()
                .filter(|(_, file)| file.filename == alt)
                .max_by_key(|(_, file)| file.id.parse::<u64>().unwrap_or_default())
                .map(|(index, _)| index)
        })?;
        self.used.borrow_mut().insert(index);
        self.attachments.get(index)
    }

    /// Whether a `file` media node in `doc` matches no attachment, or
    /// several, by `alt`, so only its Media Services id could tell which one
    /// it shows
    #[cfg(test)]
    #[must_use]
    pub fn needs_media_ids(&self, doc: &Value) -> bool {
        needs_media_ids_with(doc, &|id| self.by_media_id.contains_key(id), &|alt| {
            self.attachments
                .iter()
                .filter(|file| file.filename == alt)
                .count()
                == 1
        })
    }
}

/// Whether a `file` media node in `doc` cannot be uniquely matched by `alt`
/// against `filenames`, when no Media Services ids are known yet
#[must_use]
pub fn needs_media_ids_for_names(doc: &Value, filenames: &[&str]) -> bool {
    needs_media_ids_with(doc, &|_| false, &|alt| {
        filenames.iter().filter(|&&name| name == alt).count() == 1
    })
}

fn needs_media_ids_with(
    doc: &Value,
    has_media_id: &impl Fn(&str) -> bool,
    named_once: &impl Fn(&str) -> bool,
) -> bool {
    let is_media = matches!(kind(doc), "media" | "mediaInline");
    if is_media
        && attr(doc, "type").is_none_or(|kind| kind == "file")
        && !attr(doc, "id").is_some_and(has_media_id)
        && !attr(doc, "alt").is_some_and(named_once)
    {
        return true;
    }
    children(doc)
        .iter()
        .any(|child| needs_media_ids_with(child, has_media_id, named_once))
}
