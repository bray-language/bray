use num_bigint::BigInt;

/// Sums that differ by a constant. They share their range and their links, which only one of them has. The newest ties
/// can be removed again.
#[derive(Clone, Default)]
pub(super) struct Ties {
    /// The sum that each sum was tied to, and by how much it exceeds that one.
    leads: Vec<Option<(usize, BigInt)>>,
    /// The sums that are tied to each sum, and the sum itself. They stay the same once it is tied to another one.
    members: Vec<Vec<usize>>,
    /// Those of them that operations or pairs depend on.
    used: Vec<Vec<usize>>,
}

/// How many sums were tied to a sum before others were.
pub(super) type TieMark = [usize; 2];

impl Ties {
    pub(super) fn add_sum(&mut self) {
        self.members.push(vec![self.leads.len()]);
        self.used.push(Vec::new());
        self.leads.push(None);
    }

    /// Removes the last sums, which no other one is tied to anymore.
    pub(super) fn truncate(&mut self, sums: usize) {
        self.leads.truncate(sums);
        self.members.truncate(sums);
        self.used.truncate(sums);
    }

    /// Returns the sum that has the range and the links of a sum, and by how much the sum exceeds it.
    pub(super) fn of(&self, mut sum: usize) -> (usize, BigInt) {
        let mut total = BigInt::ZERO;

        while let Some((lead, offset)) = &self.leads[sum] {
            total += offset;
            sum = *lead;
        }

        (sum, total)
    }

    pub(super) fn lead(&self, sum: usize) -> usize {
        self.path(sum).last().expect("the path starts with the sum")
    }

    /// Returns the sum and the ones that it was tied to one after the other.
    pub(super) fn path(&self, sum: usize) -> impl Iterator<Item = usize> {
        std::iter::successors(Some(sum), |sum| self.leads[*sum].as_ref().map(|(lead, _)| *lead))
    }

    pub(super) fn members(&self, sum: usize) -> &[usize] {
        &self.members[sum]
    }

    pub(super) fn used(&self, sum: usize) -> &[usize] {
        &self.used[sum]
    }

    /// Says that operations or pairs depend on a sum. Returns the sum that it is tied to.
    pub(super) fn add_use(&mut self, sum: usize) -> usize {
        let lead = self.lead(sum);

        self.used[lead].push(sum);

        lead
    }

    pub(super) fn undo_use(&mut self, lead: usize) {
        self.used[lead].pop();
    }

    /// Ties a sum, which exceeds `lead` by `offset`, together with everything that is tied to it.
    pub(super) fn tie(&mut self, sum: usize, lead: usize, offset: BigInt) -> TieMark {
        let mark = [self.members[lead].len(), self.used[lead].len()];

        for list in [&mut self.members, &mut self.used] {
            let added = std::mem::take(&mut list[sum]);

            list[lead].extend_from_slice(&added);
            list[sum] = added;
        }

        self.leads[sum] = Some((lead, offset));

        mark
    }

    pub(super) fn undo_tie(&mut self, sum: usize, [members, used]: TieMark) {
        let (lead, _) = self.leads[sum].take().expect("the sum is tied");

        self.members[lead].truncate(members);
        self.used[lead].truncate(used);
    }
}
