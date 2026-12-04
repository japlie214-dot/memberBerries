//! Forms as data (T062 phase P1).
//!
//! A **form** is the declared shape of a node: its title and desc rules, its typed fields (kept
//! inside `properties`), its edge slots (label, direction, target forms, how many) and a few
//! behaviour switches. This crate holds:
//!
//! - [`FormDef`], the closed, versioned JSON definition, and its own checks ([`def`]);
//! - the three built-in forms `topic`, `fact` and `claim`, compiled in and immutable ([`builtin`]);
//! - the check of a node against a form ([`node`]), which reproduces today's built-in rules;
//! - the additive-only rule for a new version of a form ([`evolve`]);
//! - the global registry of custom forms, `<data>/forms/forms.redb` ([`registry`]).
//!
//! Nothing here is wired to a tool yet: the Memory Pocket keeps its compiled write path, and a
//! differential test proves the generic check gives the same verdicts and the same stored edges.
//! Pockets (P2) and the form tools (P3) build on this.

pub mod builtin;
pub mod def;
pub mod evolve;
pub mod node;
pub mod registry;

pub use builtin::{builtin_form, builtin_forms, is_builtin, is_reserved_form_name};
pub use def::{
    DescMode, DescRule, Extra, FieldDef, FieldType, FormDef, Hygiene, LabelRule, ListItem,
    RetractRule, SlotDef, TitleRule,
};
pub use evolve::additive_changes;
pub use node::{validate_node, FormNodeInput, TargetInfo, ValidNode};
pub use registry::{FormInfo, Limits, Registry, StoredForm};

/// The schema number of a form definition this program reads and writes.
pub const FORM_SCHEMA: u32 = 1;
/// Ceilings that no configuration can raise (section 4.3 of the design).
pub const MAX_CUSTOM_FORMS: usize = 64;
pub const MAX_FORM_VERSIONS: u32 = 32;
pub const MAX_DEFINITION_BYTES: usize = 8 * 1024;
pub const MAX_FIELDS: usize = 24;
pub const MAX_SLOTS: usize = 8;
pub const MAX_SLOT_EDGES: u32 = 16;
pub const MAX_INSTRUCTION_BYTES: usize = 400;
pub const MAX_DESCRIPTION_BYTES: usize = 160;
