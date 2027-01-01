//! 文本内核（Tinc 精简子集）：位置换算、选区与光标移动基础、自动换行与文字整形判断。

pub mod editing;
pub mod text;

pub use editing::movement;
pub use editing::selection::Selection;
pub use text::wrap;
pub use text::{Line, LineEnding, Lines};
