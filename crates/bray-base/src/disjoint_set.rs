/// Groups of numbered members. Two groups become one when any two of their members are joined.
#[derive(Debug)]
pub struct DisjointSet {
    parents: Vec<usize>,
    ranks: Vec<u8>,
}

impl DisjointSet {
    /// Puts each of `length` members into a group of its own.
    pub fn new(length: usize) -> Self {
        Self {
            parents: (0..length).collect(),
            ranks: vec![0; length],
        }
    }

    /// Adds a member with a group of its own and returns it.
    pub fn add(&mut self) -> usize {
        self.parents.push(self.parents.len());
        self.ranks.push(0);

        self.parents.len() - 1
    }

    /// Returns the member that stands for the group of a member. Joining groups can change it.
    pub fn find(&mut self, mut member: usize) -> usize {
        let mut root = member;

        while self.parents[root] != root {
            root = self.parents[root];
        }

        while self.parents[member] != member {
            let parent = self.parents[member];

            self.parents[member] = root;
            member = parent;
        }

        root
    }

    /// Joins the groups of two members.
    pub fn union(&mut self, left: usize, right: usize) {
        let mut left = self.find(left);
        let mut right = self.find(right);

        if left == right {
            return;
        }

        if self.ranks[left] < self.ranks[right] {
            std::mem::swap(&mut left, &mut right);
        }

        self.parents[right] = left;

        if self.ranks[left] == self.ranks[right] {
            self.ranks[left] = self.ranks[left].saturating_add(1);
        }
    }
}
