mod assertion;
mod boundary;
mod control;
mod effect;
mod flow;
mod foreign;
mod generator;
mod grammar;
mod lambda;
mod list;
mod r#match;
mod missing;
mod operator;
mod postfix;
mod primary;
mod template;
mod type_form;

#[cfg(test)]
mod test_support;

pub(in crate::parser) use grammar::EXPRESSION_START_KINDS;
pub(crate) use grammar::GENERIC_ARGUMENT_LIST_FOLLOWERS;
pub(in crate::parser) use operator::{at_infix_operator, only_continues_expression};
pub(crate) use operator::{binding_strength, is_assignment_operator};
