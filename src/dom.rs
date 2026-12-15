//! A small mutable HTML tree.
//!
//! Documents are parsed with html5ever (through `scraper`) and copied into an
//! arena of nodes that can be edited in place: attributes set and removed,
//! elements removed with or without the text that follows them, tags dropped
//! while keeping their content, and subtrees copied between documents. The
//! operations follow lxml's, which the extraction heuristics were tuned on.

use std::fmt::Write as _;

/// Index of a node in its [`Document`].
pub type NodeId = usize;

#[derive(Debug, Clone, PartialEq)]
pub enum NodeKind {
    Document,
    Element {
        name: String,
        attrs: Vec<(String, String)>,
    },
    Text(String),
    Comment(String),
}

#[derive(Debug, Clone)]
pub struct Node {
    pub kind: NodeKind,
    pub parent: Option<NodeId>,
    pub children: Vec<NodeId>,
}

/// An HTML document held as an arena of nodes.
#[derive(Debug, Clone)]
pub struct Document {
    nodes: Vec<Node>,
    root: NodeId,
}

/// Elements whose text (and the text right after them) [`Document::text`]
/// leaves out.
const SKIP_TEXT_TAGS: &[&str] = &["script", "style", "select", "option", "textarea"];

const VOID_TAGS: &[&str] = &[
    "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param", "source",
    "track", "wbr",
];

impl Default for Document {
    fn default() -> Self {
        Self::new()
    }
}

impl Document {
    /// An empty document holding only the document node.
    pub fn new() -> Self {
        Document {
            nodes: vec![Node {
                kind: NodeKind::Document,
                parent: None,
                children: Vec::new(),
            }],
            root: 0,
        }
    }

    /// Parses an HTML document. A leading `<?xml ...?>` declaration is dropped.
    pub fn parse(html: &str) -> Self {
        let html = strip_xml_declaration(html);
        let parsed = scraper::Html::parse_document(html);
        let mut doc = Document::new();
        // Iterative copy, so very deep documents do not overflow the stack.
        let mut stack = vec![(parsed.tree.root(), doc.root)];
        while let Some((src, dst_parent)) = stack.pop() {
            for child in src.children().rev().collect::<Vec<_>>().into_iter().rev() {
                let kind = match child.value() {
                    scraper::Node::Element(el) => NodeKind::Element {
                        name: el.name().to_ascii_lowercase(),
                        attrs: el
                            .attrs()
                            .map(|(k, v)| (k.to_string(), v.to_string()))
                            .collect(),
                    },
                    scraper::Node::Text(t) => NodeKind::Text(t.text.to_string()),
                    scraper::Node::Comment(c) => NodeKind::Comment(c.comment.to_string()),
                    _ => continue,
                };
                let id = doc.create(kind);
                doc.append_child(dst_parent, id);
                if child.has_children() {
                    stack.push((child, id));
                }
            }
        }
        doc
    }

    /// Parses `html` and returns the document and the first element named
    /// `tag` in it (for fragments such as `<div>..</div>`).
    pub fn parse_fragment_root(html: &str, tag: &str) -> (Self, Option<NodeId>) {
        let doc = Document::parse(html);
        let found = doc.descendants(doc.root).find(|&n| doc.tag(n) == tag);
        (doc, found)
    }

    /// The document node.
    pub fn root(&self) -> NodeId {
        self.root
    }

    /// The top element (`<html>`), or the document node if there is none.
    pub fn root_element(&self) -> NodeId {
        self.nodes[self.root]
            .children
            .iter()
            .copied()
            .find(|&c| self.is_element(c))
            .unwrap_or(self.root)
    }

    /// The first `<body>` element.
    pub fn body(&self) -> Option<NodeId> {
        self.descendants(self.root).find(|&n| self.tag(n) == "body")
    }

    pub fn node(&self, id: NodeId) -> &Node {
        &self.nodes[id]
    }

    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.nodes.len() <= 1
    }

    /// Creates a detached node.
    pub fn create(&mut self, kind: NodeKind) -> NodeId {
        self.nodes.push(Node {
            kind,
            parent: None,
            children: Vec::new(),
        });
        self.nodes.len() - 1
    }

    /// Creates a detached element.
    pub fn create_element(&mut self, name: &str) -> NodeId {
        self.create(NodeKind::Element {
            name: name.to_string(),
            attrs: Vec::new(),
        })
    }

    pub fn create_text(&mut self, text: &str) -> NodeId {
        self.create(NodeKind::Text(text.to_string()))
    }

    // ----- node kinds -----

    pub fn is_element(&self, id: NodeId) -> bool {
        matches!(self.nodes[id].kind, NodeKind::Element { .. })
    }

    pub fn is_text(&self, id: NodeId) -> bool {
        matches!(self.nodes[id].kind, NodeKind::Text(_))
    }

    pub fn is_comment(&self, id: NodeId) -> bool {
        matches!(self.nodes[id].kind, NodeKind::Comment(_))
    }

    /// The tag name of an element, `""` for other nodes.
    pub fn tag(&self, id: NodeId) -> &str {
        match &self.nodes[id].kind {
            NodeKind::Element { name, .. } => name,
            _ => "",
        }
    }

    /// Renames an element.
    pub fn set_tag(&mut self, id: NodeId, tag: &str) {
        if let NodeKind::Element { name, .. } = &mut self.nodes[id].kind {
            *name = tag.to_string();
        }
    }

    /// The text of a text node.
    pub fn text_of(&self, id: NodeId) -> Option<&str> {
        match &self.nodes[id].kind {
            NodeKind::Text(t) => Some(t),
            _ => None,
        }
    }

    // ----- attributes -----

    pub fn attrs(&self, id: NodeId) -> &[(String, String)] {
        match &self.nodes[id].kind {
            NodeKind::Element { attrs, .. } => attrs,
            _ => &[],
        }
    }

    /// An attribute's value. Names are matched without regard to case.
    pub fn attr(&self, id: NodeId, name: &str) -> Option<&str> {
        self.attrs(id)
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    pub fn has_attr(&self, id: NodeId, name: &str) -> bool {
        self.attr(id, name).is_some()
    }

    pub fn set_attr(&mut self, id: NodeId, name: &str, value: &str) {
        if let NodeKind::Element { attrs, .. } = &mut self.nodes[id].kind {
            if let Some(a) = attrs.iter_mut().find(|(k, _)| k.eq_ignore_ascii_case(name)) {
                a.1 = value.to_string();
            } else {
                attrs.push((name.to_string(), value.to_string()));
            }
        }
    }

    pub fn remove_attr(&mut self, id: NodeId, name: &str) {
        if let NodeKind::Element { attrs, .. } = &mut self.nodes[id].kind {
            attrs.retain(|(k, _)| !k.eq_ignore_ascii_case(name));
        }
    }

    pub fn retain_attrs(&mut self, id: NodeId, mut keep: impl FnMut(&str, &str) -> bool) {
        if let NodeKind::Element { attrs, .. } = &mut self.nodes[id].kind {
            attrs.retain(|(k, v)| keep(k, v));
        }
    }

    // ----- navigation -----

    pub fn parent(&self, id: NodeId) -> Option<NodeId> {
        self.nodes[id].parent
    }

    pub fn children(&self, id: NodeId) -> &[NodeId] {
        &self.nodes[id].children
    }

    /// Child elements and comments, like lxml's `getchildren()`.
    pub fn child_nodes(&self, id: NodeId) -> Vec<NodeId> {
        self.nodes[id]
            .children
            .iter()
            .copied()
            .filter(|&c| !self.is_text(c))
            .collect()
    }

    /// Child elements only.
    pub fn child_elements(&self, id: NodeId) -> Vec<NodeId> {
        self.nodes[id]
            .children
            .iter()
            .copied()
            .filter(|&c| self.is_element(c))
            .collect()
    }

    fn index_in_parent(&self, id: NodeId) -> Option<(NodeId, usize)> {
        let p = self.nodes[id].parent?;
        let i = self.nodes[p].children.iter().position(|&c| c == id)?;
        Some((p, i))
    }

    pub fn prev_sibling(&self, id: NodeId) -> Option<NodeId> {
        let (p, i) = self.index_in_parent(id)?;
        i.checked_sub(1).map(|j| self.nodes[p].children[j])
    }

    pub fn next_sibling(&self, id: NodeId) -> Option<NodeId> {
        let (p, i) = self.index_in_parent(id)?;
        self.nodes[p].children.get(i + 1).copied()
    }

    /// Preceding siblings that are elements or comments, nearest first
    /// (lxml's `itersiblings(preceding=True)`).
    pub fn preceding_siblings(&self, id: NodeId) -> Vec<NodeId> {
        let Some((p, i)) = self.index_in_parent(id) else {
            return Vec::new();
        };
        self.nodes[p].children[..i]
            .iter()
            .rev()
            .copied()
            .filter(|&c| !self.is_text(c))
            .collect()
    }

    /// All nodes below `id` in document order, `id` excluded.
    pub fn descendants(&self, id: NodeId) -> Descendants<'_> {
        let mut stack: Vec<NodeId> = self.nodes[id].children.clone();
        stack.reverse();
        Descendants { doc: self, stack }
    }

    /// Elements below `id` in document order.
    pub fn descendant_elements(&self, id: NodeId) -> Vec<NodeId> {
        self.descendants(id)
            .filter(|&n| self.is_element(n))
            .collect()
    }

    /// Elements below `id` named `tag`.
    pub fn find_all(&self, id: NodeId, tag: &str) -> Vec<NodeId> {
        self.descendants(id)
            .filter(|&n| self.tag(n) == tag)
            .collect()
    }

    /// Elements below `id` whose name is in `tags`, in document order.
    pub fn find_all_in(&self, id: NodeId, tags: &[&str]) -> Vec<NodeId> {
        self.descendants(id)
            .filter(|&n| self.is_element(n) && tags.contains(&self.tag(n)))
            .collect()
    }

    /// The element ancestors of `id`, nearest first.
    pub fn ancestors(&self, id: NodeId) -> Vec<NodeId> {
        let mut out = Vec::new();
        let mut cur = self.nodes[id].parent;
        while let Some(p) = cur {
            if self.is_element(p) {
                out.push(p);
            }
            cur = self.nodes[p].parent;
        }
        out
    }

    /// True if `id` is attached below the document node.
    pub fn is_attached(&self, id: NodeId) -> bool {
        let mut cur = id;
        loop {
            if cur == self.root {
                return true;
            }
            match self.nodes[cur].parent {
                Some(p) => cur = p,
                None => return false,
            }
        }
    }

    /// The lxml-style path of an element, e.g. `/html/body/div[2]/p`.
    pub fn path(&self, id: NodeId) -> String {
        let mut parts = Vec::new();
        let mut cur = Some(id);
        while let Some(n) = cur {
            if !self.is_element(n) {
                break;
            }
            let tag = self.tag(n);
            let step = match self.nodes[n].parent {
                Some(p) if self.is_element(p) => {
                    let same: Vec<NodeId> = self.nodes[p]
                        .children
                        .iter()
                        .copied()
                        .filter(|&c| self.tag(c) == tag)
                        .collect();
                    if same.len() > 1 {
                        let pos = same.iter().position(|&c| c == n).unwrap_or(0) + 1;
                        format!("{tag}[{pos}]")
                    } else {
                        tag.to_string()
                    }
                }
                _ => tag.to_string(),
            };
            parts.push(step);
            cur = self.nodes[n].parent;
        }
        parts.reverse();
        format!("/{}", parts.join("/"))
    }

    /// Depth of an element counted in elements, the top element being 1.
    pub fn level(&self, id: NodeId) -> usize {
        self.ancestors(id).len() + 1
    }

    /// Height of the subtree below `id` counted in elements and comments;
    /// a node without children has depth 1.
    pub fn depth(&self, id: NodeId) -> usize {
        let mut max = 1;
        let mut queue = std::collections::VecDeque::from([(id, 1usize)]);
        while let Some((n, d)) = queue.pop_front() {
            let kids = self.child_nodes(n);
            if !kids.is_empty() {
                max = max.max(d + 1);
            }
            for k in kids {
                if self.is_element(k) {
                    queue.push_back((k, d + 1));
                }
            }
        }
        max
    }

    /// Elements and comments exactly `level` steps below and including
    /// `root` (which is level 1), breadth first.
    pub fn nodes_at_level(&self, root: NodeId, level: usize) -> Vec<NodeId> {
        let mut out = Vec::new();
        let mut queue = std::collections::VecDeque::from([(root, 1usize)]);
        while let Some((n, l)) = queue.pop_front() {
            if l == level {
                out.push(n);
            } else if l < level {
                for c in self.child_nodes(n) {
                    queue.push_back((c, l + 1));
                }
            }
        }
        out
    }

    // ----- text -----

    /// The text below `id`, without that of scripts, styles, form fields and
    /// comments (nor the text right after them), joined by spaces and with
    /// runs of white space collapsed.
    pub fn text(&self, id: NodeId) -> String {
        let mut parts: Vec<&str> = Vec::new();
        if let NodeKind::Text(t) = &self.nodes[id].kind {
            parts.push(t);
        }
        self.collect_text(id, &mut parts);
        crate::text::inner_trim(&parts.join(" "))
    }

    fn collect_text<'a>(&'a self, id: NodeId, parts: &mut Vec<&'a str>) {
        let mut skip_next_text = false;
        for &c in &self.nodes[id].children {
            match &self.nodes[c].kind {
                NodeKind::Text(t) => {
                    if !skip_next_text {
                        parts.push(t);
                    }
                    skip_next_text = false;
                }
                NodeKind::Comment(_) => skip_next_text = true,
                NodeKind::Element { name, .. } => {
                    if SKIP_TEXT_TAGS.contains(&name.as_str()) {
                        skip_next_text = true;
                    } else {
                        skip_next_text = false;
                        self.collect_text(c, parts);
                    }
                }
                NodeKind::Document => {}
            }
        }
    }

    /// The raw text nodes below `id`, in order, each one a separate string
    /// (lxml's `itertext()`).
    pub fn text_nodes(&self, id: NodeId) -> Vec<&str> {
        self.descendants(id)
            .filter_map(|n| self.text_of(n))
            .collect()
    }

    /// True if the element starts with a text node (lxml's `.text` is set).
    pub fn has_leading_text(&self, id: NodeId) -> bool {
        self.nodes[id]
            .children
            .first()
            .is_some_and(|&c| self.is_text(c))
    }

    /// True if a text node follows the element (lxml's `.tail` is set).
    pub fn has_tail(&self, id: NodeId) -> bool {
        self.next_sibling(id).is_some_and(|s| self.is_text(s))
    }

    /// The text of the first child text node (lxml's `.text`).
    pub fn leading_text(&self, id: NodeId) -> Option<&str> {
        self.nodes[id]
            .children
            .first()
            .and_then(|&c| self.text_of(c))
    }

    // ----- editing -----

    fn detach(&mut self, id: NodeId) {
        if let Some((p, i)) = self.index_in_parent(id) {
            self.nodes[p].children.remove(i);
        }
        self.nodes[id].parent = None;
    }

    pub fn append_child(&mut self, parent: NodeId, child: NodeId) {
        self.detach(child);
        self.nodes[child].parent = Some(parent);
        self.nodes[parent].children.push(child);
    }

    pub fn insert_child(&mut self, parent: NodeId, index: usize, child: NodeId) {
        self.detach(child);
        self.nodes[child].parent = Some(parent);
        let i = index.min(self.nodes[parent].children.len());
        self.nodes[parent].children.insert(i, child);
    }

    /// Joins the text nodes at `i` and `i + 1` of `parent` if both are text.
    fn merge_text_at(&mut self, parent: NodeId, i: usize, sep: &str) {
        let kids = &self.nodes[parent].children;
        if i + 1 >= kids.len() {
            return;
        }
        let (a, b) = (kids[i], kids[i + 1]);
        let (NodeKind::Text(ta), NodeKind::Text(tb)) = (&self.nodes[a].kind, &self.nodes[b].kind)
        else {
            return;
        };
        let joined = format!("{ta}{sep}{tb}");
        self.nodes[a].kind = NodeKind::Text(joined);
        self.nodes[parent].children.remove(i + 1);
        self.nodes[b].parent = None;
    }

    /// Removes an element together with the text that follows it (lxml's
    /// `parent.remove(el)`).
    pub fn remove_with_tail(&mut self, id: NodeId) {
        if let Some(next) = self.next_sibling(id)
            && self.is_text(next)
        {
            self.detach(next);
        }
        self.detach(id);
    }

    /// Removes an element but keeps the text that follows it, joined with a
    /// space to the text before it. Descendants named in `keep_tags` are
    /// moved to the end of the parent first.
    pub fn remove(&mut self, id: NodeId, keep_tags: &[&str]) {
        let Some((parent, i)) = self.index_in_parent(id) else {
            return;
        };
        let keep = if keep_tags.is_empty() {
            Vec::new()
        } else {
            self.find_all_in(id, keep_tags)
        };
        self.detach(id);
        // The tail now sits at index i.
        if i < self.nodes[parent].children.len() {
            let tail = self.nodes[parent].children[i];
            if let NodeKind::Text(t) = &self.nodes[tail].kind {
                if i > 0 && self.is_text(self.nodes[parent].children[i - 1]) {
                    self.merge_text_at(parent, i - 1, " ");
                } else {
                    let t = format!(" {t}");
                    self.nodes[tail].kind = NodeKind::Text(t);
                }
            }
        }
        for k in keep {
            self.append_child(parent, k);
        }
    }

    /// Removes an element and its content but keeps the text that follows
    /// it, joined to the text before it (lxml's `drop_tree()`).
    pub fn drop_tree(&mut self, id: NodeId) {
        let Some((parent, i)) = self.index_in_parent(id) else {
            return;
        };
        self.detach(id);
        if i > 0 {
            self.merge_text_at(parent, i - 1, "");
        }
    }

    /// Replaces an element with its children (lxml's `drop_tag()`).
    pub fn drop_tag(&mut self, id: NodeId) {
        let Some((parent, i)) = self.index_in_parent(id) else {
            return;
        };
        let kids = std::mem::take(&mut self.nodes[id].children);
        let n = kids.len();
        for &k in &kids {
            self.nodes[k].parent = Some(parent);
        }
        self.nodes[parent].children.splice(i..=i, kids);
        self.nodes[id].parent = None;
        // Join text that now touches: after the moved children, then before.
        if n > 0 {
            self.merge_text_at(parent, i + n - 1, "");
            if i > 0 {
                self.merge_text_at(parent, i - 1, "");
            }
        } else if i > 0 {
            self.merge_text_at(parent, i - 1, "");
        }
    }

    /// Copies the subtree at `id` of `src` into this document, detached.
    pub fn import(&mut self, src: &Document, id: NodeId) -> NodeId {
        let new = self.create(src.nodes[id].kind.clone());
        let mut stack = vec![(id, new)];
        while let Some((s, d)) = stack.pop() {
            for &c in &src.nodes[s].children {
                let nc = self.create(src.nodes[c].kind.clone());
                self.nodes[nc].parent = Some(d);
                self.nodes[d].children.push(nc);
                stack.push((c, nc));
            }
        }
        new
    }

    /// A new document holding a copy of the subtree at `id`; returns it and
    /// the id of the copy.
    pub fn extract(&self, id: NodeId) -> (Document, NodeId) {
        let mut doc = Document::new();
        let n = doc.import(self, id);
        let root = doc.root;
        doc.append_child(root, n);
        (doc, n)
    }

    // ----- serialisation -----

    /// The HTML of a node and its subtree.
    pub fn outer_html(&self, id: NodeId) -> String {
        let mut out = String::new();
        self.write_node(id, &mut out);
        out
    }

    /// The HTML of a node's children.
    pub fn inner_html(&self, id: NodeId) -> String {
        let mut out = String::new();
        for &c in &self.nodes[id].children {
            self.write_node(c, &mut out);
        }
        out
    }

    fn write_node(&self, id: NodeId, out: &mut String) {
        match &self.nodes[id].kind {
            NodeKind::Document => {
                for &c in &self.nodes[id].children {
                    self.write_node(c, out);
                }
            }
            NodeKind::Text(t) => {
                let raw = self.nodes[id]
                    .parent
                    .is_some_and(|p| matches!(self.tag(p), "script" | "style"));
                if raw {
                    out.push_str(t);
                } else {
                    out.push_str(&escape_text(t));
                }
            }
            NodeKind::Comment(c) => {
                let _ = write!(out, "<!--{c}-->");
            }
            NodeKind::Element { name, attrs } => {
                out.push('<');
                out.push_str(name);
                for (k, v) in attrs {
                    let _ = write!(out, " {k}=\"{}\"", escape_attr(v));
                }
                out.push('>');
                if VOID_TAGS.contains(&name.as_str()) {
                    return;
                }
                for &c in &self.nodes[id].children {
                    self.write_node(c, out);
                }
                let _ = write!(out, "</{name}>");
            }
        }
    }
}

/// Iterator over the nodes below a node, in document order.
pub struct Descendants<'a> {
    doc: &'a Document,
    stack: Vec<NodeId>,
}

impl Iterator for Descendants<'_> {
    type Item = NodeId;
    fn next(&mut self) -> Option<NodeId> {
        let n = self.stack.pop()?;
        self.stack
            .extend(self.doc.nodes[n].children.iter().rev().copied());
        Some(n)
    }
}

fn strip_xml_declaration(html: &str) -> &str {
    let t = html.trim_start_matches('\u{feff}');
    if t.starts_with("<?")
        && let Some(end) = t.find("?>")
    {
        return &t[end + 2..];
    }
    t
}

fn escape_text(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('\u{a0}', "&nbsp;")
}

fn escape_attr(s: &str) -> String {
    s.replace('&', "&amp;").replace('"', "&quot;")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn body(doc: &Document) -> NodeId {
        doc.body().unwrap()
    }

    #[test]
    fn parse_and_serialise() {
        let doc = Document::parse("<p class=x>a &amp; b<br>c</p>");
        assert_eq!(
            doc.inner_html(body(&doc)),
            "<p class=\"x\">a &amp; b<br>c</p>"
        );
        assert_eq!(doc.tag(doc.root_element()), "html");
    }

    #[test]
    fn xml_declaration_is_dropped() {
        let doc = Document::parse("<?xml version=\"1.0\"?><html><body><p>x</p></body></html>");
        assert_eq!(doc.inner_html(body(&doc)), "<p>x</p>");
    }

    #[test]
    fn text_skips_scripts_and_their_tail() {
        let doc = Document::parse(
            "<div>one <b>two</b><script>x</script>gone<!-- c -->also gone <i>three</i></div>",
        );
        let div = doc.find_all(doc.root(), "div")[0];
        assert_eq!(doc.text(div), "one two three");
    }

    #[test]
    fn drop_tag_merges_text() {
        let mut doc = Document::parse("<p>a <span>b</span> c</p>");
        let span = doc.find_all(doc.root(), "span")[0];
        doc.drop_tag(span);
        let p = doc.find_all(doc.root(), "p")[0];
        assert_eq!(doc.children(p).len(), 1);
        assert_eq!(doc.text_nodes(p), vec!["a b c"]);
    }

    #[test]
    fn remove_keeps_tail() {
        let mut doc = Document::parse("<p>a<b>x</b>c</p>");
        let b = doc.find_all(doc.root(), "b")[0];
        doc.remove(b, &[]);
        let p = doc.find_all(doc.root(), "p")[0];
        assert_eq!(doc.text_nodes(p), vec!["a c"]);
    }

    #[test]
    fn remove_with_tail_drops_tail() {
        let mut doc = Document::parse("<p>a<b>x</b>c</p>");
        let b = doc.find_all(doc.root(), "b")[0];
        doc.remove_with_tail(b);
        let p = doc.find_all(doc.root(), "p")[0];
        assert_eq!(doc.text_nodes(p), vec!["a"]);
    }

    #[test]
    fn remove_keeps_tags() {
        let mut doc = Document::parse("<div><figure><img src=a.jpg><p>cap</p></figure></div>");
        let fig = doc.find_all(doc.root(), "figure")[0];
        doc.remove(fig, &["img"]);
        let div = doc.find_all(doc.root(), "div")[0];
        assert_eq!(doc.inner_html(div), "<img src=\"a.jpg\">");
    }

    #[test]
    fn paths_levels_and_depth() {
        let doc = Document::parse("<div><p>a</p><p>b<span>c</span></p></div>");
        let ps = doc.find_all(doc.root(), "p");
        assert_eq!(doc.path(ps[1]), "/html/body/div/p[2]");
        assert_eq!(doc.level(ps[1]), 4);
        let div = doc.find_all(doc.root(), "div")[0];
        assert_eq!(doc.depth(div), 3);
        assert_eq!(doc.nodes_at_level(doc.root_element(), 4), ps);
    }

    #[test]
    fn extract_copies_subtree() {
        let doc = Document::parse("<div id=a><p>x</p></div>");
        let div = doc.find_all(doc.root(), "div")[0];
        let (copy, n) = doc.extract(div);
        assert_eq!(copy.outer_html(n), "<div id=\"a\"><p>x</p></div>");
        assert!(copy.is_attached(n));
    }
}
