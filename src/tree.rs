//! Project hierarchy: expandable tree with filter, built from a flat /projects.json list.
use std::cell::Cell;
use std::collections::{HashMap, HashSet};

pub struct Node {
    pub id: i64,
    pub name: String,
    pub ident: String,
    pub parent: Option<i64>,
    pub depth: usize,
}

pub struct Tree {
    pub nodes: Vec<Node>, // depth-first order
    pub expanded: HashSet<i64>,
    pub sel: usize, // index into visible()
    pub filter: String,
    pub filtering: bool,
    pub top: Cell<usize>,
    kids: HashSet<i64>,
}

impl Tree {
    pub fn new(raw: Vec<(i64, String, String, Option<i64>)>) -> Tree {
        let ids: HashSet<i64> = raw.iter().map(|r| r.0).collect();
        let mut by_parent: HashMap<Option<i64>, Vec<usize>> = HashMap::new();
        for (i, r) in raw.iter().enumerate() {
            let p = r.3.filter(|p| ids.contains(p)); // parent not visible to the user: show as a root
            by_parent.entry(p).or_default().push(i);
        }
        for v in by_parent.values_mut() {
            v.sort_by_key(|&i| raw[i].1.to_lowercase());
        }
        let mut nodes = vec![];
        let mut stack: Vec<(usize, usize)> = by_parent.get(&None).map(|v| v.iter().rev().map(|&i| (i, 0)).collect()).unwrap_or_default();
        while let Some((i, d)) = stack.pop() {
            let r = &raw[i];
            nodes.push(Node { id: r.0, name: r.1.clone(), ident: r.2.clone(), parent: r.3.filter(|p| ids.contains(p)), depth: d });
            if let Some(ch) = by_parent.get(&Some(r.0)) {
                stack.extend(ch.iter().rev().map(|&c| (c, d + 1)));
            }
        }
        let kids = nodes.iter().filter_map(|n| n.parent).collect();
        Tree { nodes, expanded: HashSet::new(), sel: 0, filter: String::new(), filtering: false, top: Cell::new(0), kids }
    }

    pub fn has_kids(&self, id: i64) -> bool {
        self.kids.contains(&id)
    }

    pub fn visible(&self) -> Vec<usize> {
        if !self.filter.is_empty() {
            let f = self.filter.to_lowercase();
            let pos: HashMap<i64, usize> = self.nodes.iter().enumerate().map(|(i, n)| (n.id, i)).collect();
            let mut keep = HashSet::new();
            for (i, n) in self.nodes.iter().enumerate() {
                if n.name.to_lowercase().contains(&f) || n.ident.to_lowercase().contains(&f) {
                    let mut cur = Some(i);
                    while let Some(c) = cur {
                        if !keep.insert(c) {
                            break;
                        }
                        cur = self.nodes[c].parent.and_then(|p| pos.get(&p).copied());
                    }
                }
            }
            return (0..self.nodes.len()).filter(|i| keep.contains(i)).collect();
        }
        let mut out = vec![];
        let mut hide: Option<usize> = None;
        for (i, n) in self.nodes.iter().enumerate() {
            if let Some(d) = hide {
                if n.depth > d {
                    continue;
                }
                hide = None;
            }
            out.push(i);
            if self.has_kids(n.id) && !self.expanded.contains(&n.id) {
                hide = Some(n.depth);
            }
        }
        out
    }

    /// Position (in visible()) of the first node that matches the filter itself, not just an ancestor of a match.
    pub fn first_match(&self) -> usize {
        let f = self.filter.to_lowercase();
        self.visible().iter().position(|&i| !f.is_empty() && (self.nodes[i].name.to_lowercase().contains(&f) || self.nodes[i].ident.to_lowercase().contains(&f))).unwrap_or(0)
    }

    pub fn open(&self, id: i64) -> bool {
        !self.filter.is_empty() || self.expanded.contains(&id)
    }

    pub fn toggle(&mut self, id: i64) {
        if !self.expanded.remove(&id) {
            self.expanded.insert(id);
        }
    }

    pub fn expand_all(&mut self, on: bool) {
        self.expanded = if on { self.kids.clone() } else { HashSet::new() };
    }

    pub fn current(&self) -> Option<&Node> {
        self.visible().get(self.sel).map(|&i| &self.nodes[i])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hierarchy_collapse_filter_orphans() {
        let raw = vec![(1, "Alpha".into(), "alpha".into(), None), (2, "Beta".into(), "beta".into(), Some(1)), (3, "Gamma".into(), "g".into(), Some(2)), (4, "Orphan".into(), "o".into(), Some(99))];
        let mut t = Tree::new(raw);
        let names = |t: &Tree| t.visible().iter().map(|&i| t.nodes[i].name.clone()).collect::<Vec<_>>();
        assert_eq!(names(&t), vec!["Alpha", "Orphan"]); // collapsed; orphan is a root
        t.toggle(1);
        assert_eq!(names(&t), vec!["Alpha", "Beta", "Orphan"]);
        t.expand_all(true);
        assert_eq!(names(&t).len(), 4);
        t.filter = "gam".into();
        assert_eq!(names(&t), vec!["Alpha", "Beta", "Gamma"]); // match plus ancestors, all open
        assert_eq!(t.first_match(), 2); // cursor lands on the match, not on its ancestor
    }
}
