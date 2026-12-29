//! The chip and what is done with it, as text: what each part does, why, what this
//! model does of it and what it rests on, with small examples of register writes. For
//! a program that explains the chip to a person (the MCP server of the plugin
//! repository serves the two parts as they are).
//!
//! The text is Markdown. An example in it is a table of `cycle | register | value`
//! rows under a line `**Example \`name\`**`; `tests/guide.rs` reads every one off the
//! page, plays it and holds the text's "Look for" to what the model does. Always change
//! the text and that test together, and after a change to the chip that moves a number
//! in it.

/// How the chip behaves, part by part.
pub const CHIP: &str = include_str!("../guide/chip.md");

/// What people do with those behaviors. Points back at [CHIP].
pub const TECHNIQUES: &str = include_str!("../guide/techniques.md");
