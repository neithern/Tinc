//! 命令块：从 shell 集成记在行上的标记里划分出一条条命令。
//!
//! 标记（OSC 133 的 A、B、C、D）记在主屏的行上，随行滚入回滚缓冲、随重排移动位置，因此块的
//! 位置不单独记录，每次发送时从行上的标记重新数一遍。标记只在 shell 画提示符和运行命令时出现，
//! 刷屏时重数不频繁。行上只有块的编号，命令行、目录、运行时长按编号记在 [`Blocks`] 里。

use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::Instant;

use crate::protocol::{Block, Marks};

/// 一条命令行记录的最大长度（字节，64 KiB）。
///
/// 块每次变化时所有块连同命令行整体发给主程序，数兆字节的命令留在回滚缓冲里会让消息超过协议
/// 上限、连接断开。超长命令不记录，避免重新运行时执行不完整的命令。
const MAX_TEXT: usize = 64 * 1024;

/// 一次发送的块编码后的总大小上限（字节，[`Block::encoded_len`] 之和，8 MiB）。
///
/// 块每次变化都整体重发，包括已滚入回滚缓冲的块，消息超过协议上限会断开连接。超出时从最旧的
/// 块起不再记录命令行和目录，仍然超出时不再发送最旧的块。
const MAX_BYTES: usize = 8 << 20;

/// 一个块中不记在行上的信息。
#[derive(Debug, Default)]
struct Info {
    /// shell 报的命令行。
    text: String,
    /// 开始运行时的当前目录。
    cwd: Rc<[u8]>,
    /// 开始运行（收到 `C`）的时刻。
    started: Option<Instant>,
    /// 运行时长（毫秒），结束时计算一次。
    duration: Option<u32>,
    /// 提示符所在行（收到 `A`）。
    prompt: u64,
    /// 命令行所在行（收到 `B`，或用输出前一行）。
    command: u64,
    /// 是否收到过 `B`。
    has_command: bool,
    /// 输出第一行（收到 `C`）；尚未运行时为 `None`。
    output: Option<u64>,
    /// 结束行（收到 `D`）；尚未结束时为 `None`。
    end: Option<u64>,
    /// 退出码（收到 `D`）；未结束时为 `None`。
    exit: Option<i32>,
}

impl Info {
    /// 用记录下来的行号与状态拼出一个块（标记已滚出回滚缓冲时用）。
    fn to_block(&self, id: u32) -> Block {
        Block {
            id,
            prompt: self.prompt,
            command: self.command,
            output: self.output,
            end: self.end,
            exit: self.exit,
            duration: self.duration,
            text: self.text.clone(),
            cwd: self.cwd.to_vec(),
        }
    }
}

/// 一个终端的命令块。
#[derive(Debug, Default)]
pub(super) struct Blocks {
    /// 下一个块的编号。
    next_id: u32,
    /// 最近一个提示符开始的块。
    current: Option<u32>,
    /// 按块编号记着不在行上的信息。
    infos: HashMap<u32, Info>,
    /// 最近一次 OSC 7 报告的目录。
    ///
    /// 各个块共用同一份，程序连续输出数万个提示符时，长路径不会被复制数万份。
    pub cwd: Rc<[u8]>,
    /// 标记是否已变化（新标记、重排、清空回滚缓冲），为真时下次取出重新计数。
    pub dirty: bool,
    /// 上次看到的屏幕标记指纹，由行号和标记算出，清屏擦掉标记时随之变化。
    signature: u64,
    /// 上次发送的块，内容不变时不重复发送。
    sent: Vec<Block>,
    /// 上次补回列表的块（标记已滚出回滚缓冲）；不参与裁剪判定，避免每轮重复计数。
    tombstone: Option<u32>,
    /// 最近一次结束（收到 `D`）的块编号。
    last_finished: Option<u32>,
    /// shell 是否停在提示符上，即收到 `A` 之后、`C` 之前。
    pub at_prompt: bool,
    /// shell 在终端改宽度时自行重画提示符的哪些行，由 `A` 的 `redraw` 参数设置。这些行只调整
    /// 宽度，保留行数供 shell 重画。
    pub redraw: Redraw,
}

/// shell 在终端改宽度时自行重画的提示符行。
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(super) enum Redraw {
    /// 不重画，提示符按普通内容重排（`redraw=0`）。
    #[default]
    None,
    /// 重画整个提示符（`redraw=1`）。
    All,
    /// 只重画光标所在的逻辑行，即提示符的最后一行和已输入的命令（`redraw=last`）。
    Last,
}

impl Blocks {
    /// 开始新提示符对应的块，`line` 为提示符所在行，返回块编号，编号记在提示符所在的行上。
    pub fn prompt(&mut self, line: u64) -> u32 {
        self.next_id = self.next_id.wrapping_add(1).max(1);
        let id = self.next_id;
        self.current = Some(id);
        self.at_prompt = true;
        self.infos.insert(
            id,
            Info {
                cwd: Rc::clone(&self.cwd),
                prompt: line,
                command: line,
                ..Info::default()
            },
        );
        self.dirty = true;
        id
    }

    /// 记录命令行所在行（`B`）。
    pub fn command(&mut self, line: u64) {
        if let Some(info) = self.current.and_then(|id| self.infos.get_mut(&id))
            && info.output.is_none()
        {
            info.command = line;
            info.has_command = true;
        }
        self.dirty = true;
    }

    /// 记录命令开始运行（`C`）。
    ///
    /// `line` 为输出开始所在行；`text` 是 shell 报告的命令行，为 `None`（没有报告或不可信）
    /// 时保留已记录的命令行。
    pub fn output(&mut self, line: u64, text: Option<String>) {
        if let Some(info) = self.current.and_then(|id| self.infos.get_mut(&id)) {
            if let Some(text) = text {
                info.text = if text.len() <= MAX_TEXT {
                    text
                } else {
                    String::new()
                };
            }
            info.cwd = Rc::clone(&self.cwd);
            info.started = Some(Instant::now());
            if info.output.is_none() {
                info.output = Some(line);
                if !info.has_command {
                    info.command = line.saturating_sub(1).max(info.prompt);
                }
            }
        }
        self.at_prompt = false;
        // 该参数只对发送它的提示符有效：命令运行期间可能进入其他 shell（如 ssh），它们不会重画。
        self.redraw = Redraw::None;
        self.dirty = true;
    }

    /// 当前命令块的命令是否还在运行。
    pub fn running(&self) -> bool {
        let info = self.current.and_then(|id| self.infos.get(&id));
        info.is_some_and(|info| info.started.is_some())
    }

    /// 记录命令结束（`D`），并算出运行时长；`line` 为结束标记所在行。
    pub fn done(&mut self, line: u64, exit: Option<i32>) {
        self.last_finished = self.current;
        if let Some(info) = self.current.and_then(|id| self.infos.get_mut(&id)) {
            if let Some(started) = info.started.take() {
                info.duration = Some(started.elapsed().as_millis().min(u128::from(u32::MAX)) as u32);
            }
            info.exit = Some(exit.unwrap_or(0));
            if info.end.is_none() {
                info.end = Some(line);
            }
        }
        self.dirty = true;
    }

    /// 返回全部命令块，与上次取出时相同则返回 `None`，编码后的总大小不超过 [`MAX_BYTES`]。
    ///
    /// - `screen`：屏幕上带标记的行（绝对行号、标记），用于判断标记是否变化。
    /// - `history`：回滚缓冲中带标记的行，需要重新计数时才读取。
    /// - `first_line`：回滚缓冲的第一行，已发送的最早的块滚出回滚缓冲后需要重新计数。
    ///
    /// 最近一次结束的命令，其标记随输出滚出回滚缓冲后会用记下的行号与退出码补回列表
    /// （`tombstone`），因此本次结果里的块行号可能小于 `first_line`。
    pub fn take(
        &mut self,
        first_line: u64,
        screen: &[(u64, Marks)],
        history: impl Iterator<Item = (u64, Marks)>,
    ) -> Option<Vec<Block>> {
        // FNV-1a 64 位：偏移基与质数取该哈希的标准值，行号与标记打包后逐项异或再乘质数。
        // 该哈希只用于判断标记是否变化，不需要抗碰撞。
        let signature = screen
            .iter()
            .fold(0xcbf2_9ce4_8422_2325_u64, |hash, (line, m)| {
                let item = line
                    ^ (u64::from(m.flags) << 56)
                    ^ (u64::from(m.block) << 24)
                    ^ u64::from(m.exit as u32);
                (hash ^ item).wrapping_mul(0x0100_0000_01b3)
            });
        // 补回来的块行号已不在回滚缓冲里，不能让它每轮都触发重新计数。
        let trimmed = self
            .sent
            .iter()
            .find(|b| Some(b.id) != self.tombstone)
            .is_some_and(|b| b.prompt < first_line);
        if !self.dirty && !trimmed && signature == self.signature {
            return None;
        }
        self.dirty = false;
        self.signature = signature;

        let mut blocks = collect(history.chain(screen.iter().copied()));
        // 从最新的块向前填入命令行、目录和时长，容纳不下的旧块不再记录命令行和目录并释放已记录的
        // 部分；块本身也容纳不下时，更旧的块都不发送。
        let mut bytes = 0;
        let mut first = 0;
        for (i, block) in blocks.iter_mut().enumerate().rev() {
            if let Some(info) = self.infos.get_mut(&block.id) {
                block.duration = info.duration;
                if bytes + block.encoded_len() + info.text.len() + info.cwd.len() <= MAX_BYTES {
                    block.text.clone_from(&info.text);
                    block.cwd = info.cwd.to_vec();
                } else {
                    info.text = String::new();
                    info.cwd = Rc::default();
                }
            }
            bytes += block.encoded_len();
            if bytes > MAX_BYTES {
                first = i + 1;
                break;
            }
        }
        blocks.drain(..first);
        // 不在任何行上的块（已滚出回滚缓冲或被擦除）和不再发送的块不必记录。当前块始终保留：
        // 提示符可能在绘制完成之前就被清屏。
        let current = self.current;
        let alive: HashSet<u32> = blocks.iter().map(|b| b.id).collect();
        let finished = self.last_finished;
        self.infos.retain(|id, _| {
            Some(*id) == current || alive.contains(id) || Some(*id) == finished
        });
        // 最近一次结束的命令，其标记随输出滚出回滚缓冲后，`collect` 就再也数不出这一块，
        // 下游会把「块被裁掉」误读成「没有命令在跑」：`wait` / `watch` 收不到 `command_done`，
        // `--last-command` 报 `has_block: false`。用记下来的行号与退出码补回这一块（放在最前，
        // 它的行号小于回滚缓冲第一行，仍在其余块之前）。
        self.tombstone = None;
        if let Some(id) = finished
            && !alive.contains(&id)
            && !blocks.iter().any(|b| b.id == id)
            && let Some(info) = self.infos.get(&id)
            && info.exit.is_some()
            && info.prompt < first_line
        {
            blocks.insert(0, info.to_block(id));
            self.tombstone = Some(id);
        }
        if blocks == self.sent {
            return None;
        }
        self.sent.clone_from(&blocks);
        Some(blocks)
    }
}

/// 按顺序统计标记，返回各个块的位置，命令行、目录和时长由 [`Blocks::take`] 填入。
///
/// 同一行上的多个标记按 C、D、A、B 的顺序处理：没有输出的命令，结束（`D`）和下一个提示符
/// （`A`）常常与开始运行（`C`）落在同一行。
fn collect(marks: impl Iterator<Item = (u64, Marks)>) -> Vec<Block> {
    let mut blocks: Vec<Block> = Vec::new();
    // 记录最后一个块是否报告过 B。没有报告时（多行命令、shell 不报告 B），命令行取开始输出
    // 的前一行。
    let mut has_command = false;
    for (line, m) in marks {
        if m.flags & Marks::OUTPUT != 0
            && let Some(block) = open(&mut blocks)
            && block.output.is_none()
        {
            block.output = Some(line);
            if !has_command {
                block.command = line.saturating_sub(1).max(block.prompt);
            }
        }
        if m.flags & Marks::DONE != 0
            && let Some(block) = open(&mut blocks)
        {
            block.end = Some(line);
            block.exit = Some(m.exit);
        }
        if m.flags & Marks::PROMPT != 0 {
            if let Some(block) = open(&mut blocks) {
                block.end = Some(line);
            }
            blocks.push(Block {
                id: m.block,
                prompt: line,
                command: line,
                ..Block::default()
            });
            has_command = false;
        }
        if m.flags & Marks::COMMAND != 0
            && let Some(block) = open(&mut blocks)
            && block.output.is_none()
        {
            block.command = line;
            has_command = true;
        }
    }
    blocks
}

/// 返回最后一个尚未结束的块。
fn open(blocks: &mut [Block]) -> Option<&mut Block> {
    blocks.last_mut().filter(|b| b.end.is_none())
}
