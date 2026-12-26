use super::context::InferenceTypeId;

/// The inference variables of the expressions or of the blocks of one check, in the order of their IDs.
pub(super) struct NodeVariables<Id> {
    nodes: Vec<Id>,
    variables: Vec<InferenceTypeId>,
}

impl<Id: Copy + Ord> NodeVariables<Id> {
    /// Adds the variable of a node whose ID comes after the ones that are already there.
    pub(super) fn push(&mut self, node: Id, variable: InferenceTypeId) {
        assert!(
            self.nodes.last().is_none_or(|last| *last < node),
            "the nodes of a check come in the order of their IDs"
        );

        self.nodes.push(node);
        self.variables.push(variable);
    }

    pub(super) fn get(&self, node: Id) -> Option<InferenceTypeId> {
        let index = self.nodes.binary_search(&node).ok()?;

        Some(self.variables[index])
    }

    pub(super) fn nodes(&self) -> &[Id] {
        &self.nodes
    }

    pub(super) fn iter(&self) -> impl Iterator<Item = (Id, InferenceTypeId)> + '_ {
        self.nodes.iter().copied().zip(self.variables.iter().copied())
    }
}

impl<Id> Default for NodeVariables<Id> {
    fn default() -> Self {
        Self { nodes: Vec::new(), variables: Vec::new() }
    }
}
