//! `selectedcontent` support for customizable `select` elements.

use rustium_dom::{Document, NodeId};

/// Clones the selected option of each `select` into its `selectedcontent`.
///
/// The specification does this whenever an option is popped off the stack of
/// open elements. Doing it once at the end gives the same final tree while
/// scripts cannot observe the intermediate states.
pub fn update_selectedcontent(doc: &mut Document) {
    let selects: Vec<NodeId> = doc.descendants(Document::ROOT).filter(|&n| doc.is_html(n, "select")).collect();
    for select in selects {
        if doc.attr(select, "multiple").is_some() {
            continue;
        }
        let Some(target) = doc.descendants(select).find(|&n| doc.is_html(n, "selectedcontent")) else { continue };
        let Some(option) = selected_option(doc, select) else { continue };
        for old in doc.children(target).to_vec() {
            doc.detach(old);
        }
        for child in doc.children(option).to_vec() {
            let copy = doc.clone_subtree(child);
            doc.append(target, copy);
        }
    }
}

/// The option a single-choice `select` displays: the last one marked
/// `selected`, otherwise the first that is not disabled.
pub fn selected_option(doc: &Document, select: NodeId) -> Option<NodeId> {
    let options = || doc.descendants(select).filter(|&n| doc.is_html(n, "option"));
    options()
        .filter(|&o| doc.attr(o, "selected").is_some())
        .last()
        .or_else(|| options().find(|&o| doc.attr(o, "disabled").is_none()))
}
