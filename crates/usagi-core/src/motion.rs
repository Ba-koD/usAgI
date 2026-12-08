//! 위젯의 움직임: 계정 전환, 모양 바꾸기, 켜고 끄기, 마우스를 올린 로고 → 톱니바퀴, 마우스를 올리면 보이는 계정 점. 그리는 법은 플랫폼마다 다르고 시간과 거리는 여기서 함께

use std::time::Instant;

const TURN_SECS: f32 = 0.22;
const GEAR_SECS: f32 = 0.18;
const FADE_SECS: f32 = 0.16;
/// 계정을 넘길 때 밀리는 거리 (논리 px)
pub const SLIDE: f32 = 12.0;

/// 계정 전환의 한 장면: (밀린 정도 -1..1, 진하기 0..1)
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Step {
    pub out: (f32, f32),
    pub into: (f32, f32),
}

/// `start`에 시작한 전환의 지금 장면. 끝났으면 None
pub fn turn(start: Instant) -> Option<Step> {
    let t = start.elapsed().as_secs_f32() / TURN_SECS;
    (t < 1.0).then(|| step(t))
}

/// 나가는 계정은 먼저 흐려지고, 들어오는 계정은 반대쪽에서 제자리로
pub fn step(t: f32) -> Step {
    let e = 1.0 - (1.0 - t).powi(3);
    Step { out: (-e, (1.0 - 1.6 * e).max(0.0)), into: (1.0 - e, e) }
}

/// 켜면 서서히 나타나고 끄면 서서히 사라짐
#[derive(Default)]
pub struct Fade {
    on: bool,
    t: f32,
    last: Option<Instant>,
}

impl Fade {
    pub fn set(&mut self, on: bool) {
        if on != self.on {
            self.on = on;
            self.last.get_or_insert_with(Instant::now);
        }
    }

    /// 켜져 있거나 나타나는 중
    pub fn is_on(&self) -> bool {
        self.on
    }

    /// 지난번부터 흐른 시간만큼 진행
    pub fn tick(&mut self) {
        let Some(last) = self.last else { return };
        self.advance(last.elapsed().as_secs_f32());
        self.last = (self.t != if self.on { 1.0 } else { 0.0 }).then(Instant::now);
    }

    fn advance(&mut self, secs: f32) {
        self.t = (self.t + if self.on { secs } else { -secs } / FADE_SECS).clamp(0.0, 1.0);
    }

    pub fn moving(&self) -> bool {
        self.last.is_some()
    }

    /// 진하기 0..1
    pub fn level(&self) -> f32 {
        self.t
    }

    /// 끈 뒤 다 사라짐
    pub fn gone(&self) -> bool {
        !self.on && self.t == 0.0
    }
}

/// 마우스를 올린 로고(몇 번째인지)가 톱니바퀴로 바뀌는 중인지
#[derive(Default)]
pub struct Gear {
    over: Option<usize>,
    at: usize,
    t: f32,
    last: Option<Instant>,
}

impl Gear {
    /// 마우스를 올린 로고. 바뀌었으면 true
    pub fn hover(&mut self, over: Option<usize>) -> bool {
        if over == self.over {
            return false;
        }
        if over.is_some_and(|at| at != self.at) {
            self.t = 0.0;
        }
        self.at = over.unwrap_or(self.at);
        self.over = over;
        self.last.get_or_insert_with(Instant::now);
        true
    }

    /// 톱니바퀴로 바뀌었거나 바뀌는 중인 로고에 마우스가 있음
    pub fn is_over(&self) -> bool {
        self.over.is_some()
    }

    /// 지난번부터 흐른 시간만큼 진행
    pub fn tick(&mut self) {
        let Some(last) = self.last else { return };
        self.advance(last.elapsed().as_secs_f32());
        let end = if self.is_over() { 1.0 } else { 0.0 };
        self.last = (self.t != end).then(Instant::now);
    }

    fn advance(&mut self, secs: f32) {
        self.t = (self.t + if self.is_over() { secs } else { -secs } / GEAR_SECS).clamp(0.0, 1.0);
    }

    pub fn moving(&self) -> bool {
        self.last.is_some()
    }

    /// (로고, 톱니바퀴로 바뀐 정도 0..1). 모두 로고 그대로면 None
    pub fn shown(&self) -> Option<(usize, f32)> {
        (self.t > 0.0).then_some((self.at, self.t))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accounts_slide_past_each_other_and_settle() {
        assert_eq!(step(0.0), Step { out: (0.0, 1.0), into: (1.0, 0.0) });
        assert_eq!(step(1.0), Step { out: (-1.0, 0.0), into: (0.0, 1.0) });
        // 겹쳐 더해도 넘치지 않게
        assert!((0..=20).map(|i| step(i as f32 / 20.0)).all(|s| s.out.1 + s.into.1 <= 1.0001));
    }

    #[test]
    fn widgets_fade_in_and_out() {
        let mut f = Fade::default();
        assert!(f.gone() && !f.moving());
        f.set(true);
        assert!(f.moving() && !f.gone() && f.level() == 0.0);
        f.advance(FADE_SECS / 2.0);
        assert!((f.level() - 0.5).abs() < 0.01);
        f.set(false);
        f.advance(FADE_SECS / 4.0);
        assert!((f.level() - 0.25).abs() < 0.01 && !f.gone(), "나타나다 말고 사라지기");
        f.advance(1.0);
        f.tick();
        assert!(f.gone() && !f.moving());
    }

    #[test]
    fn the_logo_turns_into_a_gear_only_while_hovered() {
        let mut g = Gear::default();
        assert!(!g.hover(None) && !g.moving() && g.shown().is_none());
        assert!(g.hover(Some(1)) && !g.hover(Some(1)) && g.moving() && g.is_over());
        g.advance(GEAR_SECS / 2.0);
        assert_eq!(g.shown(), Some((1, 0.5)));
        g.advance(GEAR_SECS);
        assert_eq!(g.shown(), Some((1, 1.0)));
        g.tick();
        assert!(!g.moving(), "다 바뀌면 멈춤");
        assert!(g.hover(None) && g.moving() && !g.is_over());
        g.advance(GEAR_SECS / 4.0);
        assert!(g.shown().is_some_and(|(at, t)| at == 1 && (t - 0.75).abs() < 0.01), "되돌아가는 중에도 같은 로고");
        g.hover(Some(0));
        assert_eq!(g.shown(), None, "다른 로고는 처음부터");
    }
}
