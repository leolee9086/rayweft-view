use anyhow::{Context as _, Result};
use serde::{Deserialize, Serialize};
use std::any::Any;
use winit::{
    event::{MouseButton, MouseScrollDelta, WindowEvent},
    keyboard::{KeyCode, ModifiersState, PhysicalKey},
};

/// 区域名由贡献者定义；空模式集合表示这个区域内的任意模式。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Scope {
    title: &'static str,
    area: &'static str,
    modes: &'static [&'static str],
}
impl Scope {
    pub const VIEW: Self = Self::region("viewport", "视口 · 通用");
    pub const fn region(area: &'static str, title: &'static str) -> Self {
        Self {
            area,
            title,
            modes: &[],
        }
    }
    pub const fn modes(title: &'static str, modes: &'static [&'static str]) -> Self {
        Self {
            modes,
            title,
            ..Self::VIEW
        }
    }
    pub fn label(self) -> &'static str {
        self.title
    }
    pub fn overlaps(self, b: Self) -> bool {
        self.area == b.area
            && (self.modes.is_empty()
                || b.modes.is_empty()
                || self.modes.iter().any(|m| b.modes.contains(m)))
    }
    pub fn active(self, mode: &str) -> bool {
        self.area == Self::VIEW.area && (self.modes.is_empty() || self.modes.contains(&mode))
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trigger {
    Press,
    Hold,
    Click,
    Drag,
    Native(&'static str),
}
impl Trigger {
    pub fn label(self) -> &'static str {
        match self {
            Self::Press => "按下 / 滚动",
            Self::Hold => "按住",
            Self::Click => "单击",
            Self::Drag => "拖动",
            Self::Native(name) => name,
        }
    }
    pub fn editable(self) -> bool {
        !matches!(self, Self::Native(_))
    }
    pub fn accepts(self, c: Chord) -> bool {
        match self {
            Self::Native(_) => false,
            Self::Drag => matches!(c.key, Button::Mouse(_)),
            Self::Hold => !matches!(c.key, Button::Wheel(_)),
            Self::Click => !matches!(c.key, Button::Wheel(_)),
            Self::Press => true,
        }
    }
    pub fn parallel(self, other: Self) -> bool {
        matches!(
            (self, other),
            (Self::Click, Self::Drag) | (Self::Drag, Self::Click)
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Pulse {
    Press(f32),
    Drag(f32, f32),
}
type Handler = dyn Fn(&mut dyn Any, Pulse) -> Result<()> + Send + Sync;
enum Target {
    Run(Box<Handler>),
    Hold(Box<dyn Fn(bool) + Send + Sync>),
    State(Box<dyn Any + Send + Sync>),
    Native,
}
pub struct Binding {
    pub title: &'static str,
    pub scope: Scope,
    pub trigger: Trigger,
    pub defaults: Vec<Chord>,
    target: Target,
}
impl Binding {
    fn create(
        title: &'static str,
        scope: Scope,
        trigger: Trigger,
        keys: impl Into<Vec<Chord>>,
        target: Target,
    ) -> Self {
        Self {
            title,
            scope,
            trigger,
            defaults: keys.into(),
            target,
        }
    }
    /// 按键和拖动在事件线程同步执行。独立插件只需捕获自己的服务，无须依赖窗口具体类型。
    pub fn listen(
        title: &'static str,
        scope: Scope,
        trigger: Trigger,
        keys: impl Into<Vec<Chord>>,
        run: impl Fn(Pulse) -> Result<()> + Send + Sync + 'static,
    ) -> Self {
        Self::create(
            title,
            scope,
            trigger,
            keys,
            Target::Run(Box::new(move |_, p| run(p))),
        )
    }
    pub fn on<T: Any>(
        title: &'static str,
        scope: Scope,
        trigger: Trigger,
        keys: impl Into<Vec<Chord>>,
        run: impl Fn(&mut T, Pulse) -> Result<()> + Send + Sync + 'static,
    ) -> Self {
        Self::create(
            title,
            scope,
            trigger,
            keys,
            Target::Run(Box::new(move |host, p| {
                run(
                    host.downcast_mut::<T>()
                        .context("窗口端点与宿主类型不匹配")?,
                    p,
                )
            })),
        )
    }
    /// 按住的所有结束路径（含失焦、换绑和插件卸载）均由同一捕获对象释放。
    pub fn hold(
        title: &'static str,
        scope: Scope,
        keys: impl Into<Vec<Chord>>,
        run: impl Fn(bool) + Send + Sync + 'static,
    ) -> Self {
        Self::create(
            title,
            scope,
            Trigger::Hold,
            keys,
            Target::Hold(Box::new(run)),
        )
    }
    /// 连续移动等由消费者每帧合并求值；数据的具体类型和解释权属于贡献者。
    pub fn state(
        title: &'static str,
        scope: Scope,
        trigger: Trigger,
        keys: impl Into<Vec<Chord>>,
        data: impl Any + Send + Sync,
    ) -> Self {
        Self::create(title, scope, trigger, keys, Target::State(Box::new(data)))
    }
    pub fn native(
        title: &'static str,
        scope: Scope,
        gesture: &'static str,
        keys: impl Into<Vec<Chord>>,
    ) -> Self {
        Self::create(title, scope, Trigger::Native(gesture), keys, Target::Native)
    }
    pub fn data<T: Any>(&self) -> Option<&T> {
        if let Target::State(data) = &self.target {
            data.downcast_ref()
        } else {
            None
        }
    }
    pub fn execute(&self, host: &mut dyn Any, pulse: Pulse) -> Result<()> {
        match &self.target {
            Target::Run(run) => run(host, pulse),
            _ => anyhow::bail!("非即时命令：{}", self.title),
        }
    }
    pub fn held(&self, down: bool) {
        if let Target::Hold(f) = &self.target {
            f(down)
        }
    }
    pub fn mount(
        self,
        ctx: &cordis::Context,
        bus: &std::sync::Arc<cordis_commands::Commands>,
        name: &'static str,
    ) -> Result<()> {
        anyhow::ensure!(
            matches!(
                (&self.trigger, &self.target),
                (Trigger::Hold, Target::Hold(_) | Target::State(_))
                    | (Trigger::Native(_), Target::Native)
                    | (
                        Trigger::Press | Trigger::Click | Trigger::Drag,
                        Target::Run(_) | Target::State(_)
                    )
            ),
            "触发器和处理器不兼容：{name}"
        );
        bus.register_endpoint(ctx, name, self.title, self)
    }
}
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum Button {
    Key(KeyCode),
    Mouse(MouseButton),
    Wheel(bool),
}
pub const CTRL: u8 = 1;
pub const SHIFT: u8 = 2;
pub const ALT: u8 = 4;
pub const WIN: u8 = 8;
impl Button {
    pub fn modifier(self) -> u8 {
        use KeyCode::*;
        match self {
            Self::Key(ControlLeft | ControlRight) => CTRL,
            Self::Key(ShiftLeft | ShiftRight) => SHIFT,
            Self::Key(AltLeft | AltRight) => ALT,
            Self::Key(SuperLeft | SuperRight) => WIN,
            _ => 0,
        }
    }
    fn canonical(self) -> Self {
        use KeyCode::*;
        match self.modifier() {
            CTRL => Self::Key(ControlLeft),
            SHIFT => Self::Key(ShiftLeft),
            ALT => Self::Key(AltLeft),
            WIN => Self::Key(SuperLeft),
            _ => self,
        }
    }
    fn label(self) -> String {
        use MouseButton::*;
        match self {
            Self::Key(k) => {
                let text = format!("{k:?}");
                match k {
                    KeyCode::Escape => "Esc".into(),
                    KeyCode::BracketLeft => "[".into(),
                    KeyCode::BracketRight => "]".into(),
                    KeyCode::Minus => "-".into(),
                    KeyCode::Equal => "=".into(),
                    _ => text
                        .trim_start_matches("Key")
                        .trim_start_matches("Digit")
                        .to_string(),
                }
            }
            Self::Mouse(m) => match m {
                Left => "鼠标左键".into(),
                Right => "鼠标右键".into(),
                Middle => "鼠标中键".into(),
                Back => "鼠标后退键".into(),
                Forward => "鼠标前进键".into(),
                Other(i) => format!("鼠标键 {i}"),
            },
            Self::Wheel(up) => if up { "滚轮上滚" } else { "滚轮下滚" }.into(),
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug, Hash)]
#[serde(deny_unknown_fields)]
pub struct Chord {
    pub key: Button,
    pub mods: u8,
}
pub fn key(k: KeyCode) -> Chord {
    Chord {
        key: Button::Key(k),
        mods: 0,
    }
}
pub fn mouse(m: MouseButton) -> Chord {
    Chord {
        key: Button::Mouse(m),
        mods: 0,
    }
}
pub fn wheel(up: bool) -> Chord {
    Chord {
        key: Button::Wheel(up),
        mods: 0,
    }
}
impl Chord {
    pub fn with(self, bits: u8) -> Self {
        Self { mods: bits, ..self }
    }
    pub fn canonical(self) -> Self {
        Self {
            key: self.key.canonical(),
            mods: self.mods & !self.key.modifier(),
        }
    }
    pub fn label(self) -> String {
        let mut parts = vec![];
        let bits = self.mods | self.key.modifier();
        for (mask, name) in [(CTRL, "Ctrl"), (SHIFT, "Shift"), (ALT, "Alt"), (WIN, "Win")] {
            if bits & mask != 0 {
                parts.push(name.to_string());
            }
        }
        if self.key.modifier() == 0 {
            parts.push(self.key.label());
        }
        parts.join("+")
    }
}

#[derive(Default)]
pub struct Detector {
    pub mods: u8,
    sides: std::collections::HashSet<Button>,
}
#[derive(Clone, Copy, Debug)]
pub struct Stroke {
    pub chord: Chord,
    pub down: bool,
    pub amount: f32,
}
impl Detector {
    // 修饰键本身也能作为动作键，左右等价。切换布局和中文输入法不改变物理位置。
    pub fn event(&mut self, e: &WindowEvent) -> Option<Stroke> {
        let (button, down, amount) = match e {
            WindowEvent::ModifiersChanged(m) => {
                self.mods = bits(m.state());
                return None;
            }
            WindowEvent::Focused(false) => {
                *self = Self::default();
                return None;
            }
            WindowEvent::KeyboardInput {
                event,
                is_synthetic: false,
                ..
            } if !event.repeat => {
                let PhysicalKey::Code(k) = event.physical_key else {
                    return None;
                };
                (Button::Key(k), event.state.is_pressed(), 1.)
            }
            WindowEvent::MouseInput { button, state, .. } => {
                (Button::Mouse(*button), state.is_pressed(), 1.)
            }
            WindowEvent::MouseWheel { delta, .. } => {
                let v = match delta {
                    MouseScrollDelta::LineDelta(_, y) => *y,
                    MouseScrollDelta::PixelDelta(p) => p.y as f32 / 100.,
                };
                if !v.is_finite() || v == 0. {
                    return None;
                }
                (Button::Wheel(v > 0.), true, v.abs())
            }
            _ => return None,
        };
        self.stroke(button, down, amount)
    }
    fn stroke(&mut self, button: Button, down: bool, amount: f32) -> Option<Stroke> {
        if button.modifier() != 0 {
            let changed = if down {
                self.sides.insert(button)
            } else {
                self.sides.remove(&button)
            };
            if !changed
                || self
                    .sides
                    .iter()
                    .any(|b| *b != button && b.modifier() == button.modifier())
            {
                return None;
            }
        }
        if down {
            self.mods |= button.modifier();
        } else {
            self.mods &= !button.modifier();
        }
        Some(Stroke {
            chord: Chord {
                key: button,
                mods: self.mods,
            }
            .canonical(),
            down,
            amount,
        })
    }
}
fn bits(m: ModifiersState) -> u8 {
    u8::from(m.control_key()) * CTRL
        | u8::from(m.shift_key()) * SHIFT
        | u8::from(m.alt_key()) * ALT
        | u8::from(m.super_key()) * WIN
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn two_shifts_share_one_hold_and_focus_loss_resets_both() {
        let mut d = Detector::default();
        let a = Button::Key(KeyCode::ShiftLeft);
        let b = Button::Key(KeyCode::ShiftRight);
        let first = d.stroke(b, true, 1.).unwrap();
        assert!(first.down);
        assert_eq!(first.chord, key(KeyCode::ShiftLeft));
        assert!(d.stroke(a, true, 1.).is_none());
        assert!(d.stroke(b, false, 1.).is_none());
        assert_eq!(d.mods, SHIFT);
        let last = d.stroke(a, false, 1.).unwrap();
        assert_eq!(first.chord, last.chord);
        assert!(!last.down);
        assert_eq!(d.mods, 0);
        d.stroke(a, true, 1.);
        d.stroke(b, true, 1.);
        d.event(&WindowEvent::Focused(false));
        assert_eq!(d.mods, 0);
        assert!(d.stroke(b, false, 1.).is_none());
        assert!(d.stroke(a, true, 1.).unwrap().down);
    }
}
