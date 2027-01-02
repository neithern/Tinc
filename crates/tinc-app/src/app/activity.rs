//! 活动指示器（转菊花 / 不确定进度条）注册表与 CPUI 式节拍。
//!
//! 借鉴 CPUI `ui/feedback.rs::spinner_leaf` 与 `Canvas` `animated/revision` 模型：
//! - 每个持续活动的指示器占用固定槽位，绘制时记录自己的精确 ink 矩形（含抗锯齿外扩）；
//! - 转菊花按固定步进（8 spokes、1 turn/s）推进，只在跨过步进时间点时请求下一帧；
//! - 遮挡 / 最小化 / 关闭动画时不再请求帧，动效关闭时保持静止；
//! - 调度层与局部脏区都直接从注册表取矩形，避免各处手写一套区域/条件。

use std::cell::Cell;
use std::time::{Duration, Instant};

use cpui_render::Rect;

/// 转菊花每圈的可视步数（对齐 CPUI `SPOKES`）。
pub(crate) const SPINNER_SPOKES: u64 = 8;
/// 转菊花每步纳秒数（CPUI `TURNS_PER_SECOND = 1.0` × 8 步/圈 → 每步 125ms）。
const SPINNER_STEP_NANOS: u128 = 125_000_000;

/// 当前可见的转菊花/不确定进度条来源分类，供动画驱动判定与
/// 局部脏区判定共享同一套来源判断，避免两处条件漂移。
#[derive(Clone, Copy, Default)]
pub(crate) struct SpinnerTargets {
    /// 顶栏按钮上的转菊花（连接到… / 新建 Agent 探测）。
    pub(crate) header: bool,
    /// 右上角 Toast / 上传进度卡片上的不确定态进度条。
    pub(crate) toast: bool,
    /// 行内 Agent 快捷指令首次探测转菊花。
    pub(crate) inline: bool,
    /// 设置页忙碌/更新不确定进度条。
    pub(crate) settings: bool,
}

impl SpinnerTargets {
    pub(crate) fn any(self) -> bool {
        self.header || self.toast || self.inline || self.settings
    }

    /// 是否存在需要步进节拍的转菊花图标。
    pub(crate) fn spinner_icon(self) -> bool {
        self.header || self.inline
    }

    /// 是否存在连续扫过的不确定进度条。
    pub(crate) fn indeterminate_bar(self) -> bool {
        self.toast || self.settings
    }
}

/// 活动指示器槽位（固定容量，稳定排序，便于调度/脏区与视图共享）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(usize)]
pub(crate) enum ActivitySlot {
    /// 顶栏「连接到…」按钮的探测转菊花。
    HeaderConnect = 0,
    /// 顶栏「新建 Agent」按钮的探测转菊花。
    HeaderNewAgent,
    /// 行内 Agent 快捷指令首次探测转菊花。
    InlineAgentDetect,
    /// 右上角 SSH 上传进度条（不确定态）。
    ToastUpload,
    /// 右上角更新下载 Toast 进度条（不确定态）。
    ToastDownload,
    /// 设置页「命令行工具」授权/忙碌进度条。
    SettingsIntegrationShell,
    /// 设置页「Agent Skill」授权/忙碌进度条。
    SettingsIntegrationSkill,
    /// 设置页「关于」检查更新/不确定态下载进度条。
    SettingsAbout,
}

impl ActivitySlot {
    /// 全部槽位（固定顺序）。
    pub(crate) const ALL: [Self; 8] = [
        Self::HeaderConnect,
        Self::HeaderNewAgent,
        Self::InlineAgentDetect,
        Self::ToastUpload,
        Self::ToastDownload,
        Self::SettingsIntegrationShell,
        Self::SettingsIntegrationSkill,
        Self::SettingsAbout,
    ];
}

/// 活动指示器种类。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ActivityKind {
    /// 步进式转菊花（spinner）。
    Spinner,
    /// 不确定态进度条（连续扫过）。
    IndeterminateBar,
}

/// 单个槽位注册的绘制信息。
#[derive(Debug, Clone, Copy)]
pub(crate) struct ActivityRecord {
    pub kind: ActivityKind,
    /// 含抗锯齿/阴影外扩、已按窗口裁剪的局部脏区。
    pub rect: Rect,
}

/// 单窗口活动指示器注册表（全部使用 `Cell`，绘制函数可只读 `&App` 记录）。
pub(crate) struct ActivityRegistry {
    slots: [Cell<Option<ActivityRecord>>; ActivitySlot::ALL.len()],
    epoch: Instant,
}

impl Default for ActivityRegistry {
    fn default() -> Self {
        Self {
            slots: std::array::from_fn(|_| Cell::new(None)),
            epoch: Instant::now(),
        }
    }
}

impl ActivityRegistry {
    /// 开始一帧绘制：整帧时清空全部槽位（随后由各视图重新记录活动项）；局部帧保留旧记录。
    pub(crate) fn begin_frame(&self, partial: bool) {
        if !partial {
            self.clear_all();
        }
    }

    /// 清空全部槽位。
    pub(crate) fn clear_all(&self) {
        for slot in ActivitySlot::ALL {
            self.slots[slot as usize].set(None);
        }
    }

    /// 记录一个活动指示器（矩形由视图按 ink 规范计算并裁剪）。
    pub(crate) fn record(&self, slot: ActivitySlot, kind: ActivityKind, rect: Rect) {
        if rect.w > 0.0 && rect.h > 0.0 {
            self.slots[slot as usize].set(Some(ActivityRecord { kind, rect }));
        } else {
            self.slots[slot as usize].set(None);
        }
    }

    /// 清除一个槽位。
    pub(crate) fn clear(&self, slot: ActivitySlot) {
        self.slots[slot as usize].set(None);
    }

    /// 读取一个槽位的记录。
    pub(crate) fn get(&self, slot: ActivitySlot) -> Option<ActivityRecord> {
        self.slots[slot as usize].get()
    }

    /// 自注册表 epoch 起的运行时长（用于连续扫过的不确定进度条相位）。
    pub(crate) fn elapsed(&self, now: Instant) -> Duration {
        now.saturating_duration_since(self.epoch)
    }

    /// 转菊花当前步进相位（单位：圈，取值 `0..1`，每 125ms 前进 1/8 圈）。
    pub(crate) fn spinner_turn(&self, now: Instant) -> f32 {
        spinner_turn_at(self.epoch, now)
    }

    /// 当前转菊花步进序号（自注册表 epoch 起每 [`SPINNER_STEP`] 加一）。
    pub(crate) fn spinner_step(&self, now: Instant) -> u64 {
        let elapsed = now.saturating_duration_since(self.epoch).as_nanos();
        u64::try_from(elapsed / SPINNER_STEP_NANOS).unwrap_or(u64::MAX)
    }

    /// 返回当前步进之后的下一帧截止时刻。
    pub(crate) fn next_spinner_turn(&self, now: Instant) -> Instant {
        let step = self.spinner_step(now);
        let next = step.saturating_add(1);
        let nanos = u128::from(next).saturating_mul(SPINNER_STEP_NANOS);
        self.epoch
            .checked_add(Duration::from_nanos(u64::try_from(nanos).unwrap_or(u64::MAX)))
            .unwrap_or(now)
    }
}

/// 根据时间计算步进式转菊花相位（单位：圈，0..1）；供视图/测试共用。
pub(crate) fn spinner_turn_at(epoch: Instant, now: Instant) -> f32 {
    let elapsed = now.saturating_duration_since(epoch).as_nanos();
    let step = u64::try_from(elapsed / SPINNER_STEP_NANOS).unwrap_or(u64::MAX);
    (step % SPINNER_SPOKES) as f32 / SPINNER_SPOKES as f32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spinner_advances_one_eighth_turn_every_125ms() {
        let epoch = Instant::now();
        let at = |ms: u64| epoch + Duration::from_millis(ms);
        assert_eq!(spinner_turn_at(epoch, at(0)), 0.0);
        assert_eq!(spinner_turn_at(epoch, at(124)), 0.0);
        assert!((spinner_turn_at(epoch, at(125)) - 0.125).abs() < 1e-6);
        assert!((spinner_turn_at(epoch, at(500)) - 0.5).abs() < 1e-6);
        // 8 步回到起点（整数圈）
        assert_eq!(spinner_turn_at(epoch, at(1000)), 0.0);
        assert!((spinner_turn_at(epoch, at(1125)) - 0.125).abs() < 1e-6);
    }

    #[test]
    fn registry_records_and_clears_slots() {
        let reg = ActivityRegistry::default();
        let rect = Rect::new(10.0, 20.0, 12.0, 12.0);
        reg.record(ActivitySlot::HeaderConnect, ActivityKind::Spinner, rect);
        assert_eq!(
            reg.get(ActivitySlot::HeaderConnect).map(|r| (r.kind, r.rect)),
            Some((ActivityKind::Spinner, rect))
        );
        reg.clear(ActivitySlot::HeaderConnect);
        assert!(reg.get(ActivitySlot::HeaderConnect).is_none());
        reg.record(ActivitySlot::ToastUpload, ActivityKind::IndeterminateBar, rect);
        reg.begin_frame(true);
        assert!(reg.get(ActivitySlot::ToastUpload).is_some());
        reg.begin_frame(false);
        assert!(reg.get(ActivitySlot::ToastUpload).is_none());
    }

    #[test]
    fn registry_next_turn_is_after_current_step_boundary() {
        let reg = ActivityRegistry::default();
        let now = reg.epoch + Duration::from_millis(300); // step 2
        let next = reg.next_spinner_turn(now);
        assert!(next > now);
        assert_eq!(next, reg.epoch + Duration::from_millis(375));
    }
}