//! Places the advancements of a tab like the original: a tidy tree by the
//! method of Reingold and Tilford, as improved by Buchheim, Jünger and Leipert.
use super::Advancement;

struct Node {
    /// The place in the list of advancements.
    index: usize,
    parent: Option<usize>,
    before: Option<usize>,
    /// The number among its brothers, from 1.
    number: usize,
    children: Vec<usize>,
    ancestor: Option<usize>,
    thread: Option<usize>,
    x: i32,
    y: f32,
    modifier: f32,
    change: f32,
    shift: f32,
}

#[derive(Default)]
struct Plan(Vec<Node>);

pub(super) fn arrange(list: &mut [Advancement]) {
    for root in 0..list.len() {
        if list[root].parent.is_some() || list[root].display.is_none() {
            continue;
        }
        let mut plan = Plan::default();
        plan.add(list, root, None, None, 1, 0);
        plan.first_walk(0);
        let top = plan.0[0].y;
        let least = plan.second_walk(0, 0.0, 0, top);
        for node in &mut plan.0 {
            if least < 0.0 {
                node.y -= least;
            }
            if let Some(display) = &mut list[node.index].display {
                display.place = (node.x as f32, node.y);
            }
        }
    }
}

impl Plan {
    fn add(
        &mut self,
        list: &[Advancement],
        index: usize,
        parent: Option<usize>,
        before: Option<usize>,
        number: usize,
        depth: i32,
    ) -> usize {
        let place = self.0.len();
        self.0.push(Node {
            index,
            parent,
            before,
            number,
            children: Vec::new(),
            ancestor: Some(place),
            thread: None,
            x: depth,
            y: -1.0,
            modifier: 0.0,
            change: 0.0,
            shift: 0.0,
        });
        let mut last = None;
        for child in &list[index].children {
            last = self.add_child(list, *child, place, last, depth + 1);
        }
        place
    }

    /// Those without a picture are skipped, but not what follows them.
    fn add_child(
        &mut self,
        list: &[Advancement],
        index: usize,
        parent: usize,
        mut last: Option<usize>,
        depth: i32,
    ) -> Option<usize> {
        if list[index].display.is_some() {
            let number = self.0[parent].children.len() + 1;
            let child = self.add(list, index, Some(parent), last, number, depth);
            self.0[parent].children.push(child);
            return Some(child);
        }
        for child in &list[index].children {
            last = self.add_child(list, *child, parent, last, depth);
        }
        last
    }

    fn first_walk(&mut self, at: usize) {
        let before = self.0[at].before.map(|before| self.0[before].y + 1.0);
        let children = self.0[at].children.clone();
        let (Some(first), Some(last)) = (children.first(), children.last()) else {
            self.0[at].y = before.unwrap_or(0.0);
            return;
        };
        let mut default = *first;
        for child in &children {
            self.first_walk(*child);
            default = self.apportion(*child, default);
        }
        let (mut shift, mut change) = (0.0, 0.0);
        for child in children.iter().rev() {
            let child = &mut self.0[*child];
            child.y += shift;
            child.modifier += shift;
            change += child.change;
            shift += child.shift + change;
        }
        let middle = (self.0[*first].y + self.0[*last].y) / 2.0;
        match before {
            Some(y) => {
                self.0[at].y = y;
                self.0[at].modifier = y - middle;
            }
            None => self.0[at].y = middle,
        }
    }

    fn second_walk(&mut self, at: usize, offset: f32, depth: i32, mut least: f32) -> f32 {
        self.0[at].y += offset;
        self.0[at].x = depth;
        least = least.min(self.0[at].y);
        let inner = offset + self.0[at].modifier;
        for child in self.0[at].children.clone() {
            least = self.second_walk(child, inner, depth + 1, least);
        }
        least
    }

    fn left(&self, at: usize) -> Option<usize> {
        let node = &self.0[at];
        node.thread.or(node.children.first().copied())
    }

    fn right(&self, at: usize) -> Option<usize> {
        let node = &self.0[at];
        node.thread.or(node.children.last().copied())
    }

    fn apportion(&mut self, at: usize, default: usize) -> usize {
        let (Some(before), Some(parent)) = (self.0[at].before, self.0[at].parent) else {
            return default;
        };
        let (mut in_right, mut out_right) = (at, at);
        let (mut in_left, mut out_left) = (before, self.0[parent].children[0]);
        let modifier = |plan: &Self, node: usize| plan.0[node].modifier;
        let (mut sum_in_right, mut sum_out_right) = (modifier(self, at), modifier(self, at));
        let mut sum_in_left = modifier(self, in_left);
        let mut sum_out_left = modifier(self, out_left);
        while let (Some(next_left), Some(next_right)) = (self.right(in_left), self.left(in_right)) {
            in_left = next_left;
            in_right = next_right;
            out_left = self.left(out_left).unwrap_or(out_left);
            out_right = self.right(out_right).unwrap_or(out_right);
            self.0[out_right].ancestor = Some(at);
            let shift = self.0[in_left].y + sum_in_left - (self.0[in_right].y + sum_in_right) + 1.0;
            if shift > 0.0 {
                let ancestor = self.0[in_left].ancestor;
                let from = ancestor
                    .filter(|ancestor| self.0[parent].children.contains(ancestor))
                    .unwrap_or(default);
                self.push_apart(from, at, shift);
                sum_in_right += shift;
                sum_out_right += shift;
            }
            sum_in_left += modifier(self, in_left);
            sum_in_right += modifier(self, in_right);
            sum_out_left += modifier(self, out_left);
            sum_out_right += modifier(self, out_right);
        }
        if let Some(next) = self.right(in_left)
            && self.right(out_right).is_none()
        {
            self.0[out_right].thread = Some(next);
            self.0[out_right].modifier += sum_in_left - sum_out_right;
            return default;
        }
        if let Some(next) = self.left(in_right)
            && self.left(out_left).is_none()
        {
            self.0[out_left].thread = Some(next);
            self.0[out_left].modifier += sum_in_right - sum_out_left;
        }
        at
    }

    fn push_apart(&mut self, from: usize, to: usize, shift: f32) {
        let between = self.0[to].number as f32 - self.0[from].number as f32;
        if between != 0.0 {
            self.0[to].change -= shift / between;
            self.0[from].change += shift / between;
        }
        let node = &mut self.0[to];
        node.shift += shift;
        node.y += shift;
        node.modifier += shift;
    }
}
