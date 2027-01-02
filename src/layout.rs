//! Where panes go inside a tab, and tabs inside the bar.
use crate::config::{Align, Dir, Layout, Panes};

#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct Area { pub x: usize, pub y: usize, pub w: usize, pub h: usize }
impl Area {
    pub fn right(&self) -> usize { self.x + self.w }
    pub fn bottom(&self) -> usize { self.y + self.h }
    pub fn contains(&self, x: f64, y: f64) -> bool { x >= self.x as f64 && y >= self.y as f64 && x < self.right() as f64 && y < self.bottom() as f64 }
    /// Cuts the area in two, with `gap` between. `side`: next to each other.
    fn cut(self, side: bool, ratio: f32, gap: usize) -> (Area, Area) {
        let len = if side { self.w } else { self.h };
        let room = len.saturating_sub(gap);
        let a = ((room as f32 * ratio).round() as usize).clamp(room.min(1), room.saturating_sub(1).max(room.min(1)));
        let b = room - a;
        if side { (Area { w: a, ..self }, Area { x: self.x + len - b, w: b, ..self }) } else { (Area { h: a, ..self }, Area { y: self.y + len - b, h: b, ..self }) }
    }
}

/// Panes of the layout "splits". Leaves are ids of panes.
#[derive(Clone, Debug, PartialEq)]
pub enum Node { Leaf(u64), Split { side: bool, ratio: f32, a: Box<Node>, b: Box<Node> } }

impl Node {
    /// Whether the closest split around a pane puts it beside its neighbor, and not below.
    pub fn is_beside(&self, id: u64) -> bool {
        match self {
            Node::Leaf(_) => false,
            Node::Split { side, a, b, .. } => match [a, b].into_iter().find(|n| n.has(id)).map(|n| &**n) { Some(n @ Node::Split { .. }) => n.is_beside(id), _ => *side },
        }
    }

    fn place(&self, r: Area, gap: usize, out: &mut Vec<(u64, Area)>) {
        match self {
            Node::Leaf(id) => out.push((*id, r)),
            Node::Split { side, ratio, a, b } => { let (x, y) = r.cut(*side, *ratio, gap); a.place(x, gap, out); b.place(y, gap, out); }
        }
    }
    pub fn has(&self, id: u64) -> bool { match self { Node::Leaf(i) => *i == id, Node::Split { a, b, .. } => a.has(id) || b.has(id) } }

    /// Puts pane `new` beside pane `at`.
    pub fn insert(&mut self, at: u64, new: u64, side: bool, before: bool) {
        match self {
            Node::Leaf(i) if *i == at => { let (a, b) = if before { (new, at) } else { (at, new) }; *self = Node::Split { side, ratio: 0.5, a: Box::new(Node::Leaf(a)), b: Box::new(Node::Leaf(b)) }; }
            Node::Leaf(_) => {}
            Node::Split { a, b, .. } => if a.has(at) { a.insert(at, new, side, before) } else { b.insert(at, new, side, before) },
        }
    }
    /// Takes a pane out; the one beside it gets its room.
    pub fn remove(self, id: u64) -> Option<Node> {
        match self {
            Node::Leaf(i) => (i != id).then_some(Node::Leaf(i)),
            Node::Split { side, ratio, a, b } => match (a.remove(id), b.remove(id)) { (Some(a), Some(b)) => Some(Node::Split { side, ratio, a: Box::new(a), b: Box::new(b) }), (a, b) => a.or(b) },
        }
    }
    pub fn swap(&mut self, x: u64, y: u64) {
        match self { Node::Leaf(i) => if *i == x { *i = y } else if *i == y { *i = x }, Node::Split { a, b, .. } => { a.swap(x, y); b.swap(x, y); } }
    }
    /// Turns the split around a pane from side by side to one above the other, or back.
    pub fn rotate(&mut self, id: u64) {
        if let Node::Split { side, a, b, .. } = self { if matches!(**a, Node::Leaf(i) if i == id) || matches!(**b, Node::Leaf(i) if i == id) { *side = !*side; } else if a.has(id) { a.rotate(id) } else { b.rotate(id) } }
    }
    /// Moves the nearest edge of a pane that lies in this direction. Returns whether there is one.
    fn resize(&mut self, id: u64, across: bool, by: f32) -> bool {
        let Node::Split { side, ratio, a, b } = self else { return false };
        let inner = if a.has(id) { a.resize(id, across, by) } else if b.has(id) { b.resize(id, across, by) } else { return false };
        if inner { return true; }
        if *side == across { *ratio = (*ratio + by).clamp(0.05, 0.95); }
        *side == across
    }
    pub fn equal(&mut self) {
        fn count(n: &Node, along: bool) -> usize { match n { Node::Split { side, a, b, .. } if *side == along => count(a, along) + count(b, along), _ => 1 } }
        if let Node::Split { side, ratio, a, b } = self { let (x, y) = (count(a, *side), count(b, *side)); *ratio = x as f32 / (x + y) as f32; a.equal(); b.equal(); }
    }
}

/// How the panes of one tab are arranged.
#[derive(Clone, Debug)]
pub struct Plan { pub layout: Layout, pub tree: Option<Node>, pub main: f32, /** Shares of the panes beside each other. */ pub shares: Vec<f32>, pub zoomed: bool }

impl Plan {
    pub fn new(c: &Panes) -> Plan { Plan { layout: c.layouts[0], tree: None, main: c.main_size, shares: vec![], zoomed: false } }

    /// Brings the tree in line with the panes there are.
    pub fn sync(&mut self, ids: &[u64]) {
        let mut tree = self.tree.take();
        fn leaves(n: &Node, out: &mut Vec<u64>) { match n { Node::Leaf(i) => out.push(*i), Node::Split { a, b, .. } => { leaves(a, out); leaves(b, out); } } }
        let mut have = vec![];
        if let Some(t) = &tree { leaves(t, &mut have); }
        for id in have.iter().filter(|i| !ids.contains(i)) { tree = tree.and_then(|t| t.remove(*id)); }
        for (k, id) in ids.iter().enumerate() {
            match &mut tree { None => tree = Some(Node::Leaf(*id)), Some(t) if !t.has(*id) => { let at = if k > 0 && t.has(ids[k - 1]) { ids[k - 1] } else { *have.iter().find(|h| t.has(**h)).unwrap_or(&ids[0]) }; if t.has(at) { t.insert(at, *id, k % 2 == 1, false) } } _ => {} }
        }
        self.tree = tree;
        self.shares.resize(ids.len(), 1.0);
    }

    /// The place of every pane that is shown, in the order of `ids`.
    pub fn place(&self, ids: &[u64], active: usize, area: Area, gap: usize, c: &Panes) -> Vec<Option<Area>> {
        let n = ids.len();
        if n == 0 { return vec![]; }
        if n == 1 || self.zoomed || self.layout == Layout::Stack { return (0..n).map(|i| (i == active).then_some(area)).collect(); }
        let line = |r: Area, side: bool, which: std::ops::Range<usize>| -> Vec<Area> {
            let (mut rest, mut out) = (r, vec![]);
            let mut total: f32 = which.clone().map(|i| self.shares.get(i).copied().unwrap_or(1.0)).sum();
            let k = which.len();
            for (j, i) in which.enumerate() {
                if j + 1 == k { out.push(rest); break; }
                let s = self.shares.get(i).copied().unwrap_or(1.0);
                // The gaps still to come are not shared out.
                let len = if side { rest.w } else { rest.h };
                let free = len.saturating_sub(gap * (k - j - 1));
                let ratio = (free as f32 * s / total) / len.saturating_sub(gap).max(1) as f32;
                let (a, b) = rest.cut(side, ratio, gap);
                out.push(a);
                rest = b;
                total -= s;
            }
            out
        };
        let all: Vec<Area> = match self.layout {
            Layout::Splits => {
                let mut v = vec![];
                if let Some(t) = &self.tree { t.place(area, gap, &mut v); }
                return ids.iter().map(|i| v.iter().find(|p| p.0 == *i).map(|p| p.1)).collect();
            }
            Layout::Columns => line(area, true, 0..n), Layout::Rows => line(area, false, 0..n),
            Layout::Tall | Layout::Fat => {
                let side = self.layout == Layout::Tall;
                let m = c.main_count.min(n);
                if m == n { line(area, !side, 0..n) } else {
                    let (a, b) = area.cut(side, if c.mirrored { 1.0 - self.main } else { self.main }, gap);
                    let (a, b) = if c.mirrored { (b, a) } else { (a, b) };
                    [line(a, !side, 0..m), line(b, !side, m..n)].concat()
                }
            }
            Layout::Grid => {
                let cols = (n as f32).sqrt().ceil() as usize;
                let sizes: Vec<usize> = (0..cols).map(|c| n / cols + (c >= cols - n % cols) as usize).collect();
                let even = Plan { layout: Layout::Columns, shares: vec![1.0; cols], ..self.clone() };
                let columns = even.place(&vec![0; cols], 0, area, gap, c);
                let mut at = 0;
                columns.into_iter().flatten().zip(sizes).flat_map(|(r, k)| { at += k; line(r, false, at - k..at) }).collect()
            }
            Layout::Stack => vec![area; n],
        };
        all.into_iter().map(Some).collect()
    }

    pub fn resize(&mut self, ids: &[u64], i: usize, dir: Dir, by: f32, c: &Panes) {
        let (across, by) = match dir { Dir::Left => (true, -by), Dir::Right => (true, by), Dir::Up => (false, -by), Dir::Down => (false, by) };
        let mut share = |range: std::ops::Range<usize>, by: f32| if range.len() > 1 { let n = range.len() as f32; if let Some(s) = self.shares.get_mut(i) { *s = (*s + by * n).clamp(0.1, 20.0); } };
        match self.layout {
            Layout::Splits => if let Some(t) = &mut self.tree { t.resize(ids[i], across, by); },
            Layout::Columns if across => share(0..ids.len(), by), Layout::Rows if !across => share(0..ids.len(), by),
            Layout::Tall | Layout::Fat => {
                if (self.layout == Layout::Tall) == across { self.main = (self.main + if c.mirrored { -by } else { by }).clamp(0.05, 0.95); }
                else { let m = c.main_count.min(ids.len()); share(if i < m { 0..m } else { m..ids.len() }, by) }
            }
            Layout::Grid if !across => share(0..ids.len().div_ceil(2), by),
            _ => {}
        }
    }
    pub fn equal(&mut self, c: &Panes) { self.shares.fill(1.0); self.main = c.main_size; if let Some(t) = &mut self.tree { t.equal(); } }
}

/// The pane next to `from` in a direction, the closest one that shares the longest edge.
pub fn neighbor(all: &[Option<Area>], from: usize, dir: Dir) -> Option<usize> {
    let a = (*all.get(from)?)?;
    let overlap = |a0: usize, a1: usize, b0: usize, b1: usize| a1.min(b1).saturating_sub(a0.max(b0));
    all.iter().enumerate().filter_map(|(i, b)| {
        let b = (*b)?;
        let (gone, along) = match dir {
            Dir::Left => (a.x.checked_sub(b.right())?, overlap(a.y, a.bottom(), b.y, b.bottom())), Dir::Right => (b.x.checked_sub(a.right())?, overlap(a.y, a.bottom(), b.y, b.bottom())),
            Dir::Up => (a.y.checked_sub(b.bottom())?, overlap(a.x, a.right(), b.x, b.right())), Dir::Down => (b.y.checked_sub(a.bottom())?, overlap(a.x, a.right(), b.x, b.right())),
        };
        (i != from && along > 0).then_some((gone, usize::MAX - along, i))
    }).min().map(|b| b.2)
}

// ---- The tab bar ------------------------------------------------------------------------------

/// What the pointer is on in the tab bar. `Before` and `After` lead to tabs that don't fit.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Hit { Tab(usize), Close(usize), New, Before, After }

/// Places the tabs in a bar of `cols` cells. Drawing and clicking both use this.
#[derive(Debug, PartialEq)]
pub struct TabLayout { pub first: usize, pub shown: usize, pub start: usize, pub width: usize, pub close: bool, pub new: Option<usize>, pub after: Option<usize>, /** Cells before the whole. */ pub shift: usize }

impl TabLayout {
    pub fn new(cols: usize, tabs: usize, active: usize, buttons: bool, max: usize, align: Align) -> Self {
        let room = cols.saturating_sub(if buttons { 3 } else { 0 }).max(1);
        let tabs = tabs.max(1);
        let (mut start, mut width, mut shown) = (0, (room / tabs).min(max), tabs);
        let least = max.min(12);
        if width < least {
            // Too many to be readable: show some of them, between two arrows.
            let fits = |room: usize| (room / least).clamp(1, tabs);
            shown = fits(room);
            let inner = if shown < tabs { start = 2; room.saturating_sub(4).max(1) } else { room };
            shown = shown.min(fits(inner));
            width = (inner / shown).min(max);
        }
        let first = active.saturating_sub(shown / 2).min(tabs - shown);
        let end = start + shown * width;
        let new = (buttons && end + (start > 0) as usize * 2 + 3 <= cols).then_some(end + start);
        let used = new.map_or(end + start, |n| n + 3);
        let shift = match align { Align::Left => 0, Align::Center => cols.saturating_sub(used) / 2, Align::Right => cols.saturating_sub(used) };
        TabLayout { first, shown, start, width, close: buttons && width >= 7, new, after: (first + shown < tabs).then_some(end), shift }
    }

    /// Tabs below each other, in `rows` lines of a bar at the side.
    pub fn column(rows: usize, tabs: usize, active: usize, buttons: bool) -> Self {
        let shown = rows.saturating_sub(buttons as usize).clamp(1, tabs.max(1));
        let first = active.saturating_sub(shown / 2).min(tabs.max(1) - shown);
        TabLayout { first, shown, start: 0, width: 1, close: buttons, new: (buttons && shown < rows).then_some(shown), after: None, shift: 0 }
    }
    pub fn hit_column(&self, row: usize, col: usize, cols: usize) -> Option<Hit> {
        if self.new == Some(row) { return Some(Hit::New); }
        if row >= self.shown { return None; }
        Some(if self.close && col + 3 >= cols { Hit::Close(self.first + row) } else { Hit::Tab(self.first + row) })
    }

    pub fn hit(&self, col: usize) -> Option<Hit> {
        let col = col.checked_sub(self.shift)?;
        if self.new.is_some_and(|n| (n..n + 3).contains(&col)) { return Some(Hit::New); }
        if col < self.start { return (self.first > 0).then_some(Hit::Before); }
        let i = (col - self.start) / self.width.max(1);
        if i >= self.shown { return self.after.filter(|a| (*a..a + 2).contains(&col)).map(|_| Hit::After); }
        let right = self.start + (i + 1) * self.width;
        Some(if self.close && col + 3 >= right { Hit::Close(self.first + i) } else { Hit::Tab(self.first + i) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{Config, LAYOUTS};
    use std::path::Path;

    fn panes() -> Panes { Config::load(Path::new("/nonexistent"), &[]).unwrap_or_else(|e| panic!("{}", e.0)).0.panes }

    #[test]
    fn panes_fill_the_tab_and_never_overlap() {
        for (_, layout) in LAYOUTS { for n in 1..9usize { for (count, mirrored) in [(1, false), (2, true)] { for gap in [0, 3] {
            let c = Panes { main_count: count, mirrored, ..panes() };
            let ids: Vec<u64> = (10..10 + n as u64).collect();
            let mut p = Plan { layout, ..Plan::new(&c) };
            p.sync(&ids);
            let area = Area { x: 7, y: 20, w: 907, h: 611 };
            for dir in [Dir::Left, Dir::Right, Dir::Up, Dir::Down] { p.resize(&ids, n - 1, dir, 0.1, &c); }
            let all = p.place(&ids, 0, area, gap, &c);
            assert_eq!(all.len(), n);
            let shown: Vec<Area> = all.iter().flatten().copied().collect();
            assert_eq!(shown.len(), if layout == Layout::Stack { 1 } else { n });
            for (i, a) in shown.iter().enumerate() {
                assert!(a.w > 0 && a.h > 0 && a.x >= area.x && a.y >= area.y && a.right() <= area.right() && a.bottom() <= area.bottom(), "{layout:?} {n} {shown:?}");
                for b in &shown[..i] { assert!(a.right() <= b.x || b.right() <= a.x || a.bottom() <= b.y || b.bottom() <= a.y, "{layout:?} {n} {a:?} {b:?}"); }
            }
            if gap == 0 { assert_eq!(shown.iter().map(|a| a.w * a.h).sum::<usize>(), area.w * area.h, "{layout:?} {n} {shown:?}"); }
            // Every pane can be reached with the arrows.
            if layout != Layout::Stack {
                let mut seen = vec![0];
                while let Some(i) = seen.iter().flat_map(|i| [Dir::Left, Dir::Right, Dir::Up, Dir::Down].map(|d| neighbor(&all, *i, d))).flatten().find(|i| !seen.contains(i)) { seen.push(i); }
                assert_eq!(seen.len(), n);
            }
            let rest: Vec<u64> = ids.iter().copied().filter(|i| i % 2 == 0).collect();
            p.sync(&rest);
            assert_eq!(p.place(&rest, 0, area, gap, &c).len(), rest.len());
        } } } }
    }

    #[test]
    fn splits_follow_directions() {
        let c = panes();
        let mut p = Plan::new(&c);
        p.sync(&[1]);
        let t = p.tree.as_mut().unwrap();
        t.insert(1, 2, true, false);
        t.insert(2, 3, false, true);
        let area = Area { x: 0, y: 0, w: 100, h: 100 };
        let at = |p: &Plan| p.place(&[1, 2, 3], 0, area, 0, &c).into_iter().flatten().map(|a| (a.x, a.y, a.w, a.h)).collect::<Vec<_>>();
        assert_eq!(at(&p), [(0, 0, 50, 100), (50, 50, 50, 50), (50, 0, 50, 50)]);
        p.resize(&[1, 2, 3], 2, Dir::Right, 0.1, &c);
        assert_eq!(at(&p)[0].2, 60);
        p.tree.as_mut().unwrap().rotate(3);
        assert_eq!(at(&p), [(0, 0, 60, 100), (80, 0, 20, 100), (60, 0, 20, 100)]);
        p.equal(&c);
        assert_eq!(at(&p)[0].2, 33);
    }

    #[test]
    fn every_tab_is_reachable_at_any_width() {
        for align in [Align::Left, Align::Center, Align::Right] { for cols in 2..200 { for n in 1..40 { for active in 0..n {
            let l = TabLayout::new(cols, n, active, true, 28, align);
            assert!((l.first..l.first + l.shown).contains(&active), "{cols} {n} {active} {l:?}");
            assert!(l.first + l.shown <= n);
            let hits: Vec<Option<Hit>> = (0..cols).map(|c| l.hit(c)).collect();
            if cols >= 20 {
                assert!(hits.contains(&Some(Hit::Tab(active))) && hits.contains(&Some(Hit::Close(active))) && hits.contains(&Some(Hit::New)), "{cols} {n} {active} {l:?}");
                assert_eq!(hits.contains(&Some(Hit::Before)), l.first > 0);
                assert_eq!(hits.contains(&Some(Hit::After)), l.first + l.shown < n);
            }
            let l = TabLayout::column(cols, n, active, true);
            assert!((l.first..l.first + l.shown).contains(&active));
        } } } }
        assert_eq!(TabLayout::new(100, 2, 0, true, 28, Align::Left).hit(26), Some(Hit::Close(0)));
        assert_eq!(TabLayout::new(100, 2, 0, false, 28, Align::Left).hit(26), Some(Hit::Tab(0)));
    }
}
