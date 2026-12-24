//! 命令面板内置命令目录与 Winc 对齐的四档模糊/静态拼音检索引擎。

use crate::i18n::is_en;
use crate::menu::MenuCommand;

use super::super::shortcuts::ShortcutAction;

/// 空查询时最多置顶展示的最近执行命令数。
pub(super) const MAX_RECENT_CMDS: usize = 3;

/// 命令面板二级子选择器类型（在同一张卡片内展开子列表，`Esc` 返回 `>` 命令模式）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SubPickerKind {
    /// 切换界面配色主题（按当前深/浅模式列出全部内置主题，上下键实时预览）。
    UiTheme,
    /// 切换终端明暗主题（跟随应用 / 深色 / 浅色，上下键实时预览）。
    TerminalTheme,
    /// 新建指定 AI Agent 交互式终端标签。
    NewAgentTab,
    /// 使用指定本机 Shell 新建终端标签。
    NewShellTab,
}

/// 命令面板条目可执行的目标动作。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PaletteCmd {
    Shortcut(ShortcutAction),
    Menu(MenuCommand),
    SubPicker(SubPickerKind),
    /// 直接切换命令面板前缀（例如进入 `@` 标签 / `:` 命令块 / `~` 连接模式）。
    SwitchPrefix(&'static str),
    /// 切换当前 SSH 远端主机的完整协作信任状态。
    ToggleTrustRemoteHost,
    /// 使用远端 `tinc-pty --daemon` 正向转发保活新建标签。
    NewRemoteKeepAliveTab,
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
            PaletteCmd::SubPicker(_)
            | PaletteCmd::SwitchPrefix(_)
            | PaletteCmd::ToggleTrustRemoteHost
            | PaletteCmd::NewRemoteKeepAliveTab => None,
        }
    }

    /// 当前运行平台是否支持该命令。
    pub(crate) const fn is_available(self) -> bool {
        !self.macos_only || cfg!(target_os = "macos")
    }
}

/// 命令面板全部内置命令目录（按分组有序排列，静态拼音零外部依赖）。
pub(crate) const PALETTE_ITEMS: &[PaletteItem] = &[
    // 面板快捷模式与二级选择器
    PaletteItem {
        cmd: PaletteCmd::Shortcut(ShortcutAction::QuickOpenDir),
        zh: "快速切换目录…",
        en: "Quick Open Directory…",
        group_zh: "导航",
        group_en: "Navigation",
        pinyin: "kuaisuqiehuanmulu ksqhml qiehuanmulu qhml mulu ml cd",
        macos_only: false,
    },
    PaletteItem {
        cmd: PaletteCmd::SwitchPrefix("@"),
        zh: "跳转到标签 / 窗格…",
        en: "Switch Tab / Pane…",
        group_zh: "导航",
        group_en: "Navigation",
        pinyin: "tiaozhuandaobiaoqianchuangge tzdbqcg qiehuanbiaoqian qhbq biaoqian bq",
        macos_only: false,
    },
    PaletteItem {
        cmd: PaletteCmd::SwitchPrefix(":"),
        zh: "跳转到历史命令块…",
        en: "Jump to Command Block…",
        group_zh: "导航",
        group_en: "Navigation",
        pinyin: "tiaozhuandaolishiminglingkuai tzdlsmk lishimingling lsml minglingkuai mlk",
        macos_only: false,
    },
    PaletteItem {
        cmd: PaletteCmd::SwitchPrefix("~"),
        zh: "快速连接主机 / 启动 Agent…",
        en: "Quick Connect Host / Launch Agent…",
        group_zh: "连接",
        group_en: "Connect",
        pinyin: "kuaisulianjiezhuji ksljzj lianjiezhuji ljzj ssh yuancheng yc",
        macos_only: false,
    },
    PaletteItem {
        cmd: PaletteCmd::ToggleTrustRemoteHost,
        zh: "信任 / 取消信任当前远端主机完整协作",
        en: "Trust / Untrust Current Remote Host for Full Collaboration",
        group_zh: "连接",
        group_en: "Connect",
        pinyin: "xinrenquxiaoxinrendangqianyuanchengzhuji xrqxxr yuanchengxiezuo ycxz trust ssh ipc",
        macos_only: false,
    },
    PaletteItem {
        cmd: PaletteCmd::NewRemoteKeepAliveTab,
        zh: "使用远端 tinc-pty 保活新建标签",
        en: "New Tab via Remote tinc-pty Keep-Alive",
        group_zh: "连接",
        group_en: "Connect",
        pinyin: "shiyongyuanchengbaohuoxinjianbiaoqian syycbhxjbq yuanchengbaohuo ycbh tinc-pty daemon ssh",
        macos_only: false,
    },
    PaletteItem {
        cmd: PaletteCmd::SubPicker(SubPickerKind::UiTheme),
        zh: "切换界面主题…",
        en: "Switch UI Theme…",
        group_zh: "外观",
        group_en: "Appearance",
        pinyin: "qiehuanjiemianzhuti qhjmzt zhuti zt peise ps",
        macos_only: false,
    },
    PaletteItem {
        cmd: PaletteCmd::SubPicker(SubPickerKind::TerminalTheme),
        zh: "切换终端明暗主题…",
        en: "Switch Terminal Theme…",
        group_zh: "外观",
        group_en: "Appearance",
        pinyin: "qiehuanzhongduanminganzhuti qhzdmgzt zhongduanzhuti zdzt",
        macos_only: false,
    },
    PaletteItem {
        cmd: PaletteCmd::SubPicker(SubPickerKind::NewAgentTab),
        zh: "新建 Agent 终端…",
        en: "New Agent Terminal…",
        group_zh: "Agent",
        group_en: "Agent",
        pinyin: "xinjianagentzhongduan xjagentzd agent",
        macos_only: false,
    },
    PaletteItem {
        cmd: PaletteCmd::SubPicker(SubPickerKind::NewShellTab),
        zh: "使用指定 Shell 新建标签…",
        en: "New Tab with Shell…",
        group_zh: "Shell",
        group_en: "Shell",
        pinyin: "shiyongzhidingshellxinjianbiaoqian syzdshellxjbq shell",
        macos_only: false,
    },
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

/// 按 `query` 搜索内置命令列表，返回 `(PALETTE_ITEMS 下标列表, 置顶最近使用条数)`。
pub(super) fn search_commands_with_recent(query: &str, recent: &[usize]) -> (Vec<usize>, usize) {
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
