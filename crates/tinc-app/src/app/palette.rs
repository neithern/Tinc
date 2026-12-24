//! 命令面板（「显示所有命令」，macOS `⇧⌘P` / Linux `Ctrl+Shift+P`）。
//!
//! 对齐最新 `vendor/winc`（`PR #2605` + `fc04096d6`）的四档模糊搜索与零依赖静态拼音检索：
//! - 0..500：中/英文标题连续子串匹配（位置越靠前得分越小）；
//! - 500..999：ASCII 输入命中拼音词首前缀（精确匹配和更短词优先）；
//! - 1000..1999：中/英文标题分散子序列匹配；
//! - 2000+：ASCII 输入命中拼音词中子串。

use winit::event::{ElementState, KeyEvent};
use winit::keyboard::{Key, NamedKey};

use crate::field::TextField;
use crate::i18n::is_en;
use crate::menu::MenuCommand;

use super::geometry;
use super::keyboard::handle_field_key;
use super::shortcuts::{KeyChord, ShortcutAction};
use super::ui_state::CardMotion;
use super::{Focus, TincApp};

/// 命令面板列表最多同时显示的可见行数。
pub(crate) const PALETTE_VISIBLE_ROWS: usize = 10;
/// 空查询时最多置顶展示的最近执行命令数。
const MAX_RECENT_CMDS: usize = 3;

/// 命令面板条目可执行的目标动作。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PaletteCmd {
    Shortcut(ShortcutAction),
    Menu(MenuCommand),
}

/// 命令面板中的单条命令元数据。
#[derive(Debug, Clone, Copy)]
pub(crate) struct PaletteItem {
    pub(crate) cmd: PaletteCmd,
    pub(crate) zh: &'static str,
    pub(crate) en: &'static str,
    pub(crate) group_zh: &'static str,
    pub(crate) group_en: &'static str,
    /// 全拼与首字母（空格分隔），不切换输入法即可按拼音搜到命令。
    pub(crate) pinyin: &'static str,
    pub(crate) macos_only: bool,
}

impl PaletteItem {
    /// 返回当前界面语言下的主标题。
    pub(crate) fn title(self) -> &'static str {
        if is_en() { self.en } else { self.zh }
    }

    /// 返回当前界面语言下的分组名。
    pub(crate) fn group(self) -> &'static str {
        if is_en() {
            self.group_en
        } else {
            self.group_zh
        }
    }

    /// 返回该命令对应的快捷键动作（用于动态读取用户自定义的快捷键徽章）。
    pub(crate) fn shortcut_action(self) -> Option<ShortcutAction> {
        match self.cmd {
            PaletteCmd::Shortcut(action) => Some(action),
            PaletteCmd::Menu(menu) => ShortcutAction::from_menu_cmd(menu),
        }
    }

    /// 当前运行平台是否支持该命令。
    pub(crate) const fn is_available(self) -> bool {
        !self.macos_only || cfg!(target_os = "macos")
    }
}

/// 命令面板全部内置命令目录（按分组有序排列，静态拼音零外部依赖）。
pub(crate) const PALETTE_ITEMS: &[PaletteItem] = &[
    // 标签与窗口
    PaletteItem {
        cmd: PaletteCmd::Shortcut(ShortcutAction::NewTab),
        zh: "新建终端标签",
        en: "New Terminal Tab",
        group_zh: "Shell",
        group_en: "Shell",
        pinyin: "xinjianzhongduanbiaoqian xjzdbq xinjianbiaoqian xjbq",
        macos_only: false,
    },
    PaletteItem {
        cmd: PaletteCmd::Shortcut(ShortcutAction::NewWindow),
        zh: "新建独立窗口",
        en: "New Window",
        group_zh: "Shell",
        group_en: "Shell",
        pinyin: "xinjiandulichuangkou xjdlck xinjianchuangkou xjck",
        macos_only: false,
    },
    PaletteItem {
        cmd: PaletteCmd::Shortcut(ShortcutAction::ReopenClosedTab),
        zh: "恢复关闭的标签",
        en: "Reopen Closed Tab",
        group_zh: "Shell",
        group_en: "Shell",
        pinyin: "huifuguanbidebiaoqian hfgbdbq huifubiaoqian hfbq",
        macos_only: false,
    },
    PaletteItem {
        cmd: PaletteCmd::Shortcut(ShortcutAction::ClosePane),
        zh: "关闭当前窗格 / 标签",
        en: "Close Current Pane / Tab",
        group_zh: "Shell",
        group_en: "Shell",
        pinyin: "guanbidangqianchuangge gbdqcg guanbichuangge gbcg guanbibiaoqian gbbq",
        macos_only: false,
    },
    PaletteItem {
        cmd: PaletteCmd::Shortcut(ShortcutAction::CloseWindow),
        zh: "关闭当前窗口",
        en: "Close Window",
        group_zh: "Shell",
        group_en: "Shell",
        pinyin: "guanbidangqianchuangkou gbdqck guanbichuangkou gbck",
        macos_only: false,
    },
    // 分屏与窗格
    PaletteItem {
        cmd: PaletteCmd::Shortcut(ShortcutAction::SplitRight),
        zh: "向右拆分",
        en: "Split Right",
        group_zh: "窗格",
        group_en: "Panes",
        pinyin: "xiangyouchaifen xycf chaifen cf fenping fp",
        macos_only: false,
    },
    PaletteItem {
        cmd: PaletteCmd::Shortcut(ShortcutAction::SplitDown),
        zh: "向下拆分",
        en: "Split Down",
        group_zh: "窗格",
        group_en: "Panes",
        pinyin: "xiangxiachaifen xxcf chaifen cf fenping fp",
        macos_only: false,
    },
    PaletteItem {
        cmd: PaletteCmd::Shortcut(ShortcutAction::ToggleZoomPane),
        zh: "放大 / 还原当前窗格",
        en: "Zoom / Restore Current Pane",
        group_zh: "窗格",
        group_en: "Panes",
        pinyin: "fangdahuanyuandangqianchuangge fdhydqcg fangdachuangge fdcg",
        macos_only: false,
    },
    PaletteItem {
        cmd: PaletteCmd::Shortcut(ShortcutAction::EqualizeSplits),
        zh: "均分窗格",
        en: "Equalize Panes",
        group_zh: "窗格",
        group_en: "Panes",
        pinyin: "junfenchuangge jfcg junfen jf",
        macos_only: false,
    },
    PaletteItem {
        cmd: PaletteCmd::Shortcut(ShortcutAction::SwapPaneNext),
        zh: "与下一窗格互换位置",
        en: "Swap with Next Pane",
        group_zh: "窗格",
        group_en: "Panes",
        pinyin: "yuxiayichuanggehuhuanweizhi yxycghhwz huhuanchuangge hhcg jiaohuan jh",
        macos_only: false,
    },
    PaletteItem {
        cmd: PaletteCmd::Shortcut(ShortcutAction::DetachPane),
        zh: "拆出为独立标签",
        en: "Detach Pane to New Tab",
        group_zh: "窗格",
        group_en: "Panes",
        pinyin: "chaichuweidulibiaoqian ccwdlbq chaichu cc",
        macos_only: false,
    },
    PaletteItem {
        cmd: PaletteCmd::Shortcut(ShortcutAction::ToggleBroadcastInput),
        zh: "广播输入到所有窗格",
        en: "Broadcast Input to All Panes",
        group_zh: "窗格",
        group_en: "Panes",
        pinyin: "guangboshurudaosuoyouchuangge gbsrdsycg guangbo gb",
        macos_only: false,
    },
    PaletteItem {
        cmd: PaletteCmd::Shortcut(ShortcutAction::ToggleLockPane),
        zh: "锁定 / 解锁当前窗格",
        en: "Lock / Unlock Pane",
        group_zh: "窗格",
        group_en: "Panes",
        pinyin: "suodingjiesuodangqianchuangge sdjsdqcg suoding sd jiesuo js",
        macos_only: false,
    },
    PaletteItem {
        cmd: PaletteCmd::Shortcut(ShortcutAction::PrevTab),
        zh: "切换到上一个标签",
        en: "Previous Tab",
        group_zh: "导航",
        group_en: "Navigation",
        pinyin: "qiehuandaoshangyigebiaoqian qhdsygbq shangyigebiaoqian sygbq",
        macos_only: false,
    },
    PaletteItem {
        cmd: PaletteCmd::Shortcut(ShortcutAction::NextTab),
        zh: "切换到下一个标签",
        en: "Next Tab",
        group_zh: "导航",
        group_en: "Navigation",
        pinyin: "qiehuandaoxiayigebiaoqian qhdxygbq xiayigebiaoqian xygbq",
        macos_only: false,
    },
    PaletteItem {
        cmd: PaletteCmd::Shortcut(ShortcutAction::PrevPane),
        zh: "切换到上一个窗格",
        en: "Previous Pane",
        group_zh: "导航",
        group_en: "Navigation",
        pinyin: "qiehuandaoshangyigechuangge qhdsygcg shangyigechuangge sygcg",
        macos_only: false,
    },
    PaletteItem {
        cmd: PaletteCmd::Shortcut(ShortcutAction::NextPane),
        zh: "切换到下一个窗格",
        en: "Next Pane",
        group_zh: "导航",
        group_en: "Navigation",
        pinyin: "qiehuandaoxiayigechuangge qhdxygcg xiayigechuangge xygcg",
        macos_only: false,
    },
    PaletteItem {
        cmd: PaletteCmd::Shortcut(ShortcutAction::FocusPaneLeft),
        zh: "切换到左侧窗格",
        en: "Focus Left Pane",
        group_zh: "导航",
        group_en: "Navigation",
        pinyin: "qiehuandaozuocechuangge qhdzccg zuocechuangge zccg",
        macos_only: false,
    },
    PaletteItem {
        cmd: PaletteCmd::Shortcut(ShortcutAction::FocusPaneRight),
        zh: "切换到右侧窗格",
        en: "Focus Right Pane",
        group_zh: "导航",
        group_en: "Navigation",
        pinyin: "qiehuandaoyoucechuangge qhdyccg youcechuangge yccg",
        macos_only: false,
    },
    PaletteItem {
        cmd: PaletteCmd::Shortcut(ShortcutAction::FocusPaneUp),
        zh: "切换到上方窗格",
        en: "Focus Upper Pane",
        group_zh: "导航",
        group_en: "Navigation",
        pinyin: "qiehuandaoshangfangchuangge qhdsfcg shangfangchuangge sfcg",
        macos_only: false,
    },
    PaletteItem {
        cmd: PaletteCmd::Shortcut(ShortcutAction::FocusPaneDown),
        zh: "切换到下方窗格",
        en: "Focus Lower Pane",
        group_zh: "导航",
        group_en: "Navigation",
        pinyin: "qiehuandaoxiafangchuangge qhdxfcg xiafangchuangge xfcg",
        macos_only: false,
    },
    // Agent 与 Herdr
    PaletteItem {
        cmd: PaletteCmd::Shortcut(ShortcutAction::ToggleAgentPanel),
        zh: "切换 Agent 面板",
        en: "Toggle Agent Panel",
        group_zh: "Agent",
        group_en: "Agent",
        pinyin: "qiehuanagentmianban qhagentmb mianban mb celan cl",
        macos_only: false,
    },
    PaletteItem {
        cmd: PaletteCmd::Shortcut(ShortcutAction::SendToAgent),
        zh: "发送选区 / 命令给 Agent",
        en: "Send Selection / Command to Agent",
        group_zh: "Agent",
        group_en: "Agent",
        pinyin: "fasongxuanquminglinggeiagent fsxqmlgagent fasong fs",
        macos_only: false,
    },
    PaletteItem {
        cmd: PaletteCmd::Shortcut(ShortcutAction::NextAttention),
        zh: "跳到需要关注的终端",
        en: "Jump to Terminal Needing Attention",
        group_zh: "Agent",
        group_en: "Agent",
        pinyin: "tiaodaoxuyaoguanzhudezhongduan tdxygzdzd guanzhu gz",
        macos_only: false,
    },
    PaletteItem {
        cmd: PaletteCmd::Shortcut(ShortcutAction::OpenInlineAgent),
        zh: "呼出终端快捷指令",
        en: "Open Inline Commands",
        group_zh: "Agent",
        group_en: "Agent",
        pinyin: "huchuzhongduankuaijiezhiling hczdkjzl kuaijiezhiling kjzl",
        macos_only: false,
    },
    PaletteItem {
        cmd: PaletteCmd::Menu(MenuCommand::NewHcTab),
        zh: "新建 Herdr 终端",
        en: "New Herdr Terminal",
        group_zh: "Herdr",
        group_en: "Herdr",
        pinyin: "xinjianherdrzhongduan xjherdrzd herdr",
        macos_only: false,
    },
    PaletteItem {
        cmd: PaletteCmd::Menu(MenuCommand::AttachHcMenu),
        zh: "附加到运行中终端…",
        en: "Attach to Running Terminal…",
        group_zh: "Herdr",
        group_en: "Herdr",
        pinyin: "fujiadaoyunxingzhongzhongduan fjdyxzzd fujia fj",
        macos_only: false,
    },
    PaletteItem {
        cmd: PaletteCmd::Menu(MenuCommand::RemoteHcMachinesMenu),
        zh: "在远程机器新建终端…",
        en: "New Terminal on Remote Machine…",
        group_zh: "Herdr",
        group_en: "Herdr",
        pinyin: "zaiyuanchengjiqixinjianzhongduan zycjqxjzd yuancheng yc",
        macos_only: false,
    },
    // 编辑与查找
    PaletteItem {
        cmd: PaletteCmd::Shortcut(ShortcutAction::Find),
        zh: "在回滚缓冲中查找",
        en: "Find in Scrollback",
        group_zh: "编辑",
        group_en: "Edit",
        pinyin: "zaihuigunhuanchongzhongchazhao zhghczcz chazhao cz sousuo ss",
        macos_only: false,
    },
    PaletteItem {
        cmd: PaletteCmd::Shortcut(ShortcutAction::GlobalFind),
        zh: "全局查找（跨标签 / 窗格）",
        en: "Global Find (Across Tabs & Panes)",
        group_zh: "编辑",
        group_en: "Edit",
        pinyin: "quanjuchazhao qjcz quanjusousuo qjss",
        macos_only: false,
    },
    PaletteItem {
        cmd: PaletteCmd::Shortcut(ShortcutAction::LinkHintMode),
        zh: "键盘选择链接 / 路径",
        en: "Link / Path Hint Mode",
        group_zh: "导航",
        group_en: "Navigation",
        pinyin: "jianpanxuanzelianjielujing jpxzljlj lianjie lj lujing",
        macos_only: false,
    },
    PaletteItem {
        cmd: PaletteCmd::Shortcut(ShortcutAction::Copy),
        zh: "复制",
        en: "Copy",
        group_zh: "编辑",
        group_en: "Edit",
        pinyin: "fuzhi fz",
        macos_only: false,
    },
    PaletteItem {
        cmd: PaletteCmd::Shortcut(ShortcutAction::Paste),
        zh: "粘贴",
        en: "Paste",
        group_zh: "编辑",
        group_en: "Edit",
        pinyin: "zhantie zt",
        macos_only: false,
    },
    PaletteItem {
        cmd: PaletteCmd::Shortcut(ShortcutAction::SelectAll),
        zh: "全选",
        en: "Select All",
        group_zh: "编辑",
        group_en: "Edit",
        pinyin: "quanxuan qx",
        macos_only: false,
    },
    PaletteItem {
        cmd: PaletteCmd::Shortcut(ShortcutAction::Clear),
        zh: "清空屏幕与回滚",
        en: "Clear Screen & Scrollback",
        group_zh: "编辑",
        group_en: "Edit",
        pinyin: "qingkongpingmuyuhuigun qkpmyhg qingping qp qingkong qk",
        macos_only: false,
    },
    PaletteItem {
        cmd: PaletteCmd::Shortcut(ShortcutAction::PrevBlock),
        zh: "跳转到上一条命令",
        en: "Jump to Previous Command",
        group_zh: "导航",
        group_en: "Navigation",
        pinyin: "tiaozhuandaoshangyitiaomingling tzdsytml shangyitiaomingling sytml",
        macos_only: false,
    },
    PaletteItem {
        cmd: PaletteCmd::Shortcut(ShortcutAction::NextBlock),
        zh: "跳转到下一条命令",
        en: "Jump to Next Command",
        group_zh: "导航",
        group_en: "Navigation",
        pinyin: "tiaozhuandaoxiayitiaomingling tzdxytml xiayitiaomingling xytml",
        macos_only: false,
    },
    PaletteItem {
        cmd: PaletteCmd::Shortcut(ShortcutAction::FoldOutput),
        zh: "折叠命令输出",
        en: "Fold Command Output",
        group_zh: "视图",
        group_en: "View",
        pinyin: "zhedieminglingshuchu zdmlsc zhedie zd",
        macos_only: false,
    },
    PaletteItem {
        cmd: PaletteCmd::Shortcut(ShortcutAction::UnfoldOutput),
        zh: "展开命令输出",
        en: "Unfold Command Output",
        group_zh: "视图",
        group_en: "View",
        pinyin: "zhankaiminglingshuchu zkmlsc zhankai zk",
        macos_only: false,
    },
    PaletteItem {
        cmd: PaletteCmd::Shortcut(ShortcutAction::ScrollToTop),
        zh: "滚回历史顶部",
        en: "Scroll to Top",
        group_zh: "导航",
        group_en: "Navigation",
        pinyin: "gunhuilishidingbu ghlsdb dingbu db",
        macos_only: false,
    },
    PaletteItem {
        cmd: PaletteCmd::Shortcut(ShortcutAction::ScrollToBottom),
        zh: "滚回历史底部",
        en: "Scroll to Bottom",
        group_zh: "导航",
        group_en: "Navigation",
        pinyin: "gunhuilishidibu ghlsdb dibu",
        macos_only: false,
    },
    // 视图、窗口与设置
    PaletteItem {
        cmd: PaletteCmd::Shortcut(ShortcutAction::ZoomIn),
        zh: "放大",
        en: "Zoom In",
        group_zh: "视图",
        group_en: "View",
        pinyin: "fangda fd suofang sf",
        macos_only: false,
    },
    PaletteItem {
        cmd: PaletteCmd::Shortcut(ShortcutAction::ZoomOut),
        zh: "缩小",
        en: "Zoom Out",
        group_zh: "视图",
        group_en: "View",
        pinyin: "suoxiao sx suofang sf",
        macos_only: false,
    },
    PaletteItem {
        cmd: PaletteCmd::Shortcut(ShortcutAction::ZoomReset),
        zh: "实际大小",
        en: "Actual Size",
        group_zh: "视图",
        group_en: "View",
        pinyin: "shijidaxiao sjdx chongzhisuofang czsf",
        macos_only: false,
    },
    PaletteItem {
        cmd: PaletteCmd::Menu(MenuCommand::ToggleFullScreen),
        zh: "切换全屏幕",
        en: "Toggle Full Screen",
        group_zh: "窗口",
        group_en: "Window",
        pinyin: "qiehuanquanpingmu qhqpm quanping qp",
        macos_only: false,
    },
    PaletteItem {
        cmd: PaletteCmd::Menu(MenuCommand::MinimizeWindow),
        zh: "最小化窗口",
        en: "Minimize Window",
        group_zh: "窗口",
        group_en: "Window",
        pinyin: "zuixiaohuachuangkou zxhck zuixiaohua zxh",
        macos_only: false,
    },
    PaletteItem {
        cmd: PaletteCmd::Menu(MenuCommand::ToggleMaximizeWindow),
        zh: "最大化 / 还原窗口",
        en: "Maximize / Restore Window",
        group_zh: "窗口",
        group_en: "Window",
        pinyin: "zuidahuahuanyuanchuangkou zdhhyck zuidahua zdh",
        macos_only: false,
    },
    PaletteItem {
        cmd: PaletteCmd::Menu(MenuCommand::ToggleQuickTerminal),
        zh: "显示 / 隐藏下拉终端（全局）",
        en: "Toggle Quick Terminal (Global)",
        group_zh: "窗口",
        group_en: "Window",
        pinyin: "xianshiyincangxialazhongduan xsycxlzd xialazhongduan xlzd",
        macos_only: true,
    },
    PaletteItem {
        cmd: PaletteCmd::Shortcut(ShortcutAction::OpenSettings),
        zh: "打开设置",
        en: "Open Settings",
        group_zh: "设置",
        group_en: "Settings",
        pinyin: "dakaishezhi dksz shezhi sz pianhao ph",
        macos_only: false,
    },
    PaletteItem {
        cmd: PaletteCmd::Menu(MenuCommand::Shortcuts),
        zh: "快捷键…",
        en: "Keyboard Shortcuts…",
        group_zh: "设置",
        group_en: "Settings",
        pinyin: "kuaijiejian kjj rejian rj",
        macos_only: false,
    },
    PaletteItem {
        cmd: PaletteCmd::Menu(MenuCommand::CheckForUpdates),
        zh: "检查更新…",
        en: "Check for Updates…",
        group_zh: "应用",
        group_en: "App",
        pinyin: "jianchagengxin jcgx gengxin gx shengji sj",
        macos_only: false,
    },
    PaletteItem {
        cmd: PaletteCmd::Menu(MenuCommand::ReleaseNotes),
        zh: "更新日志",
        en: "Release Notes",
        group_zh: "帮助",
        group_en: "Help",
        pinyin: "gengxinrizhi gxrz rizhi rz",
        macos_only: false,
    },
    PaletteItem {
        cmd: PaletteCmd::Menu(MenuCommand::About),
        zh: "关于 Tinc",
        en: "About Tinc",
        group_zh: "应用",
        group_en: "App",
        pinyin: "guanyutinc gytinc guanyu gy",
        macos_only: false,
    },
    PaletteItem {
        cmd: PaletteCmd::Menu(MenuCommand::OpenGitHub),
        zh: "项目主页",
        en: "Project Homepage",
        group_zh: "帮助",
        group_en: "Help",
        pinyin: "xiangmuzhuye xmzy github",
        macos_only: false,
    },
    PaletteItem {
        cmd: PaletteCmd::Menu(MenuCommand::Quit),
        zh: "退出 Tinc",
        en: "Quit Tinc",
        group_zh: "应用",
        group_en: "App",
        pinyin: "tuichutinc tctinc tuichu tc",
        macos_only: false,
    },
];

/// 命令面板交互状态。
pub(crate) struct CommandPaletteState {
    pub(crate) field: TextField,
    /// 命中条目在 [`PALETTE_ITEMS`] 中的下标，按匹配度排序。
    pub(crate) results: Vec<usize>,
    /// 空查询时置顶展示的最近使用命令条数（用于首行标注「最近使用」）。
    pub(crate) recent_count: usize,
    pub(crate) selected: usize,
    pub(crate) scroll: usize,
    pub(crate) scroll_acc: f32,
    pub(crate) motion: CardMotion,
}

impl CommandPaletteState {
    fn new(recent: &[usize]) -> Self {
        let (results, recent_count) = search_palette_with_recent("", recent);
        Self {
            field: TextField::default(),
            results,
            recent_count,
            selected: 0,
            scroll: 0,
            scroll_acc: 0.0,
            motion: CardMotion::new(),
        }
    }

    /// 保证选中行处于可见滚动窗口内。
    pub(crate) fn ensure_selected_visible(&mut self) {
        if self.selected < self.scroll {
            self.scroll = self.selected;
        } else if self.selected >= self.scroll + PALETTE_VISIBLE_ROWS {
            self.scroll = self.selected + 1 - PALETTE_VISIBLE_ROWS;
        }
        let max_scroll = self.results.len().saturating_sub(PALETTE_VISIBLE_ROWS);
        self.scroll = self.scroll.min(max_scroll);
    }
}

/// 将查询串规范化为小写且去空白的字符序列（对齐 Winc `palette::needle`）。
pub(crate) fn needle(query: &str) -> Vec<char> {
    query
        .chars()
        .filter(|c| !c.is_whitespace())
        .flat_map(char::to_lowercase)
        .collect()
}

/// 计算 `needle` 在 `text` 中的匹配得分（越小越好）：连续子串 `0..500`，分散子序列 `1000+`。
pub(crate) fn rate(needle: &[char], text: &str) -> Option<u32> {
    if needle.is_empty() {
        return Some(0);
    }
    let hay: Vec<char> = text
        .chars()
        .filter(|c| !c.is_whitespace())
        .flat_map(char::to_lowercase)
        .collect();
    if let Some(at) = hay.windows(needle.len()).position(|w| w == needle) {
        return Some(at as u32);
    }
    let mut rest = hay.iter();
    let mut first = None;
    for c in needle {
        let at = rest.position(|h| h == c)?;
        first.get_or_insert(at);
    }
    Some(1000 + first.unwrap_or(0) as u32)
}

/// 计算 ASCII 输入与静态拼音串的匹配得分（对齐 Winc `fc04096d6`）：
/// 词首前缀 `500 + (词长 - 输入长)`（精确/更短词优先），词中匹配 `2000 + 偏移`。
pub(crate) fn rate_pinyin(typed: &str, pinyin: &str) -> Option<u32> {
    if typed.is_empty() || !typed.is_ascii() {
        return None;
    }
    pinyin
        .split(' ')
        .filter_map(|word| {
            let at = word.find(typed)?;
            Some(if at == 0 {
                500 + (word.len() - typed.len()).min(499) as u32
            } else {
                2000 + at as u32
            })
        })
        .min()
}

/// 返回 `needle` 在 `text` 原文中命中的字符下标（升序，用于主题强调色高亮）。
pub(crate) fn matched_indices(needle: &[char], text: &str) -> Vec<usize> {
    let hay: Vec<(char, usize)> = text
        .chars()
        .enumerate()
        .filter(|(_, c)| !c.is_whitespace())
        .flat_map(|(i, c)| c.to_lowercase().map(move |l| (l, i)))
        .collect();
    if needle.is_empty() || needle.len() > hay.len() {
        return Vec::new();
    }
    let same = |w: &[(char, usize)]| w.iter().map(|h| h.0).eq(needle.iter().copied());
    let mut out: Vec<usize> = match hay.windows(needle.len()).position(same) {
        Some(at) => hay[at..at + needle.len()].iter().map(|h| h.1).collect(),
        None => {
            let mut rest = hay.iter();
            let found: Option<Vec<usize>> = needle
                .iter()
                .map(|c| rest.find(|h| h.0 == *c).map(|h| h.1))
                .collect();
            found.unwrap_or_default()
        }
    };
    out.dedup();
    out
}

/// 按 `query` 搜索命令面板，返回 [`PALETTE_ITEMS`] 下标列表。
#[cfg(test)]
pub(crate) fn search_palette(query: &str, recent: &[usize]) -> Vec<usize> {
    search_palette_with_recent(query, recent).0
}

fn search_palette_with_recent(query: &str, recent: &[usize]) -> (Vec<usize>, usize) {
    let q = needle(query);
    if q.is_empty() {
        let mut out = Vec::with_capacity(PALETTE_ITEMS.len());
        for &idx in recent.iter().take(MAX_RECENT_CMDS) {
            if let Some(item) = PALETTE_ITEMS.get(idx)
                && item.is_available()
                && !out.contains(&idx)
            {
                out.push(idx);
            }
        }
        let recent_count = out.len();
        for (i, item) in PALETTE_ITEMS.iter().enumerate() {
            if item.is_available() && !out.contains(&i) {
                out.push(i);
            }
        }
        return (out, recent_count);
    }

    let typed: String = q.iter().collect();
    let mut scored: Vec<(u32, usize)> = PALETTE_ITEMS
        .iter()
        .enumerate()
        .filter(|(_, item)| item.is_available())
        .filter_map(|(i, item)| {
            let best = [item.zh, item.en, item.group_zh, item.group_en]
                .into_iter()
                .filter_map(|text| rate(&q, text))
                .chain(rate_pinyin(&typed, item.pinyin))
                .min()?;
            Some((best, i))
        })
        .collect();
    scored.sort_unstable();
    (scored.into_iter().map(|(_, i)| i).collect(), 0)
}

impl TincApp {
    /// 打开命令面板（「显示所有命令」，与查找/全局查找/弹窗菜单互斥）。
    pub(crate) fn open_command_palette(&mut self) {
        if self.window_host.flags.is_settings_window || self.window_host.confirm.is_some() {
            return;
        }
        self.stash_inline_agent_for_switch();
        if self.tabs_state.agent_panel.pending_payload.is_some() {
            self.cancel_agent_pick();
        }
        if self.settings.open {
            self.close_settings();
        }
        self.dismiss_popup();
        self.dismiss_popover(false);
        if let Some(mut gf) = self.tabs_state.search_state.global_find.take() {
            gf.field.remember();
            let query = gf.field.text().to_owned();
            self.record_search_history(&query);
        }
        self.tabs_state.search_state.global_find_leaving = None;
        self.tabs_state.search_state.find = None;
        self.tabs_state.search_state.command_palette_leaving = None;
        let animations = self.animations_enabled();
        self.runtime_caches.render_cache.scrollbars.reset_target(
            geometry::ScrollbarTarget::CommandPalette,
            false,
            animations,
        );
        self.tabs_state.search_state.command_palette = Some(Box::new(CommandPaletteState::new(
            &self.tabs_state.search_state.recent_palette_cmds,
        )));
        self.ime.preedit_cursor = None;
        self.ime.field_preedit.clear();
        self.set_focus(Focus::CommandPalette);
        self.reset_blink();
        self.request_redraw();
    }

    /// 关闭命令面板并归还焦点给当前终端（启用动效时保留最后一帧快照播放 Winc 同款淡出）。
    pub(crate) fn close_command_palette(&mut self) {
        if let Some(pal) = self.tabs_state.search_state.command_palette.take() {
            self.tabs_state.search_state.command_palette_leaving =
                pal.motion.into_ghost(self.animations_enabled());
            self.ime.field_preedit.clear();
            self.settle_focus();
            self.restore_inline_agent_for_active_pane();
            self.request_redraw();
        }
    }

    /// 根据当前输入重新计算命令面板匹配列表。
    pub(super) fn recompute_command_palette(&mut self) {
        let recent = &self.tabs_state.search_state.recent_palette_cmds;
        if let Some(pal) = &mut self.tabs_state.search_state.command_palette {
            let (results, recent_count) = search_palette_with_recent(pal.field.text(), recent);
            pal.results = results;
            pal.recent_count = recent_count;
            pal.selected = 0;
            pal.scroll = 0;
            pal.scroll_acc = 0.0;
        }
        self.request_redraw();
    }

    /// 执行命令面板中第 `result_idx` 条命中项（并记录到本次会话最近使用列表）。
    pub(super) fn execute_command_palette_item(&mut self, result_idx: usize) {
        let Some(item_idx) = self
            .tabs_state
            .search_state
            .command_palette
            .as_ref()
            .and_then(|p| p.results.get(result_idx).copied())
        else {
            return;
        };
        let Some(item) = PALETTE_ITEMS.get(item_idx).copied() else {
            return;
        };
        let recent = &mut self.tabs_state.search_state.recent_palette_cmds;
        recent.retain(|&i| i != item_idx);
        recent.insert(0, item_idx);
        recent.truncate(MAX_RECENT_CMDS);

        self.close_command_palette();
        match item.cmd {
            PaletteCmd::Shortcut(action) => {
                let _ = self.execute_shortcut_action(action);
            }
            PaletteCmd::Menu(menu) => self.execute_menu_command(menu),
        }
    }

    /// 处理命令面板聚焦时的键盘输入。
    pub(super) fn on_key_command_palette(&mut self, event: &KeyEvent, cmd: bool) {
        if event.state != ElementState::Pressed {
            return;
        }
        if !self.ime.field_preedit.is_empty()
            && matches!(
                event.logical_key,
                Key::Named(
                    NamedKey::Escape
                        | NamedKey::Enter
                        | NamedKey::ArrowUp
                        | NamedKey::ArrowDown
                        | NamedKey::PageUp
                        | NamedKey::PageDown
                )
            )
        {
            return;
        }
        if KeyChord::from_winit(event, self.pointer.input_state.modifiers)
            .is_some_and(|c| self.prefs_state.shortcuts.matches(ShortcutAction::ShowCommands, c))
        {
            self.close_command_palette();
            return;
        }
        let ctrl = self.pointer.input_state.modifiers.control_key();
        match &event.logical_key {
            Key::Named(NamedKey::Escape) => {
                self.close_command_palette();
                return;
            }
            Key::Named(NamedKey::Enter) => {
                if let Some(sel) = self
                    .tabs_state
                    .search_state
                    .command_palette
                    .as_ref()
                    .filter(|p| !p.results.is_empty())
                    .map(|p| p.selected.min(p.results.len() - 1))
                {
                    self.execute_command_palette_item(sel);
                }
                return;
            }
            Key::Named(NamedKey::ArrowUp) => {
                self.move_palette_selection(-1);
                return;
            }
            Key::Named(NamedKey::ArrowDown) => {
                self.move_palette_selection(1);
                return;
            }
            Key::Named(NamedKey::PageUp) => {
                self.move_palette_selection(-(PALETTE_VISIBLE_ROWS as isize));
                return;
            }
            Key::Named(NamedKey::PageDown) => {
                self.move_palette_selection(PALETTE_VISIBLE_ROWS as isize);
                return;
            }
            Key::Character(s) if ctrl && !cmd && s.eq_ignore_ascii_case("p") => {
                self.move_palette_selection(-1);
                return;
            }
            Key::Character(s) if ctrl && !cmd && s.eq_ignore_ascii_case("n") => {
                self.move_palette_selection(1);
                return;
            }
            _ => {}
        }

        let mut changed = false;
        let _ = self.clipboard_mut();
        if let Some(pal) = &mut self.tabs_state.search_state.command_palette {
            let before = pal.field.text().to_owned();
            let clip = self.window_host.clipboard.as_mut();
            handle_field_key(&mut pal.field, event, self.pointer.input_state.modifiers, cmd, clip);
            changed = pal.field.text() != before;
        }
        if changed {
            self.recompute_command_palette();
        }
        self.reset_blink();
        self.request_redraw();
    }

    fn move_palette_selection(&mut self, delta: isize) {
        let Some(pal) = &mut self.tabs_state.search_state.command_palette else {
            return;
        };
        let len = pal.results.len();
        if len == 0 {
            return;
        }
        if delta == -1 && pal.selected == 0 {
            pal.selected = len - 1;
        } else if delta == 1 && pal.selected + 1 >= len {
            pal.selected = 0;
        } else {
            let next = (pal.selected as isize + delta).clamp(0, (len - 1) as isize) as usize;
            pal.selected = next;
        }
        pal.ensure_selected_visible();
        self.request_redraw();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_palette_matches_chinese_english_and_pinyin() {
        let by_zh = search_palette("拆分", &[]);
        assert!(by_zh.iter().any(|&i| PALETTE_ITEMS[i].zh == "向右拆分"));

        let by_en = search_palette("split right", &[]);
        assert_eq!(PALETTE_ITEMS[by_en[0]].en, "Split Right");

        // 全拼与首字母拼音检索（精确/更短词优先）
        let by_initials = search_palette("sz", &[]);
        assert_eq!(PALETTE_ITEMS[by_initials[0]].zh, "打开设置");

        let by_full_pinyin = search_palette("qingping", &[]);
        assert_eq!(PALETTE_ITEMS[by_full_pinyin[0]].zh, "清空屏幕与回滚");
    }

    #[test]
    fn matched_indices_highlights_contiguous_and_subsequence() {
        let q = needle("拆分");
        assert_eq!(matched_indices(&q, "向右拆分"), vec![2, 3]);

        let q2 = needle("sr");
        assert_eq!(matched_indices(&q2, "Split Right"), vec![0, 6]);
    }
}
