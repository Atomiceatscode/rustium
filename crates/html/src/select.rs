//! `selectedcontent` support for customizable `select` elements.

use rustium_dom::{Document, NodeId};

/// Clones the chosen option of each `select` into its `selectedcontent`, or
/// all of its options if there may be several.
///
/// The specification does this whenever an option is popped off the stack of
/// open elements. Doing it once at the end gives the same final tree where no
/// scripts can observe the intermediate states; the engine takes care of the
/// others.
pub fn update_selectedcontent(doc: &mut Document) {
    fn copy(doc: &mut Document, n: NodeId) -> Option<NodeId> {
        if doc.element(n).is_some_and(rustium_dom::is_omitted) {
            return None;
        }
        let c = doc.clone_node(n);
        for k in doc.children(n).to_vec() {
            if let Some(k) = copy(doc, k) {
                doc.append(c, k);
            }
        }
        Some(c)
    }
    let mut roots = vec![doc.page];
    let templates: Vec<NodeId> = (0..doc.len() as u32).filter_map(|i| doc.element(NodeId(i))?.template).collect();
    roots.extend(templates);
    let selects: Vec<NodeId> = roots.iter().flat_map(|&r| doc.descendants(r).filter(|&n| doc.is_html(n, "select")).collect::<Vec<_>>()).collect();
    for select in selects {
        for target in doc.mirrors(select) {
            let shown = doc.mirrored(select);
            for old in doc.children(target).to_vec() {
                doc.detach(old);
            }
            for n in shown {
                if let Some(c) = copy(doc, n) {
                    doc.append(target, c);
                }
            }
        }
    }
}
