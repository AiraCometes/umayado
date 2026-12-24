//! The flowing of long record names, kept apart from the window and the disk.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::time::{Duration, Instant};

use rune::{Live, Tx};

const FLOW_HEAD: Duration = Duration::from_millis(500);
const FLOW_TAIL: Duration = Duration::from_millis(1000);
const FLOW_BACK: Duration = Duration::from_millis(250);
const FLOW_FRAME: Duration = Duration::from_millis(16);
const FLOW_SPEED: f32 = 60.0;
pub(crate) const FLOW_FADE: f32 = 36.0;

#[derive(Clone)]
pub(crate) struct FlowLives {
    pub offset: Live<[f32; 2]>,
    pub left_rect: Live<[f32; 4]>,
    pub right_rect: Live<[f32; 4]>,
    pub left_opacity: Live<f32>,
    pub right_opacity: Live<f32>,
}

impl Default for FlowLives {
    fn default() -> Self {
        Self {
            offset: Live::new([0.0, 0.0]),
            left_rect: Live::new([0.0, 0.0, 0.0, 19.0]),
            right_rect: Live::new([0.0, 0.0, 0.0, 19.0]),
            left_opacity: Live::new(0.0),
            right_opacity: Live::new(0.0),
        }
    }
}

#[derive(Clone, Copy, Default)]
struct FlowGeom {
    viewport: Option<[f32; 4]>,
    content: Option<[f32; 4]>,
}

struct FlowRun {
    key: String,
    started: Instant,
    base: f32,
}

pub(crate) struct FlowState {
    lives: RefCell<HashMap<String, FlowLives>>,
    geometry: HashMap<String, FlowGeom>,
    marks: RefCell<HashMap<String, Vec<String>>>,
    hover: Option<String>,
    focus: Option<String>,
    pressed: Option<String>,
    run: Option<FlowRun>,
    rest: HashMap<String, f32>,
    search_delay: u8,
    reduced_motion: Cell<bool>,
    capture: Option<(String, f32)>,
    #[cfg(test)]
    last_wake: Cell<Option<Duration>>,
}

impl FlowState {
    pub(crate) fn new() -> Self {
        Self {
            lives: RefCell::new(HashMap::new()),
            geometry: HashMap::new(),
            marks: RefCell::new(HashMap::new()),
            hover: None,
            focus: None,
            pressed: None,
            run: None,
            rest: HashMap::new(),
            search_delay: 0,
            reduced_motion: Cell::new(false),
            capture: None,
            #[cfg(test)]
            last_wake: Cell::new(None),
        }
    }

    pub(crate) fn lives_for(&self, key: &str) -> FlowLives {
        self.lives
            .borrow_mut()
            .entry(key.to_owned())
            .or_default()
            .clone()
    }

    pub(crate) fn register_marks(&self, key: &str, marks: &[String]) {
        let mut registered = self.marks.borrow_mut();
        if marks.is_empty() {
            registered.remove(key);
        } else {
            registered.insert(key.to_owned(), marks.to_vec());
        }
    }

    pub(crate) fn set_reduced_motion(&self, reduced: bool) {
        self.reduced_motion.set(reduced);
    }

    pub(crate) fn reduced_motion(&self) -> bool {
        self.reduced_motion.get()
    }

    pub(crate) fn hovered(&self, key: &str) -> bool {
        self.hover.as_deref() == Some(key)
    }

    pub(crate) fn pressed(&self, key: &str) -> bool {
        self.pressed.as_deref() == Some(key)
    }

    pub(crate) fn set_pressed(&mut self, key: Option<&str>) -> bool {
        let next = key.map(str::to_owned);
        if self.pressed == next {
            return false;
        }
        self.pressed = next;
        true
    }

    pub(crate) fn clear_pressed(&mut self) -> bool {
        self.pressed.take().is_some()
    }

    pub(crate) fn forget(&mut self, key: &str) {
        self.lives.borrow_mut().remove(key);
        self.geometry.remove(key);
        self.marks.borrow_mut().remove(key);
        self.rest.remove(key);
        if self.hover.as_deref() == Some(key) {
            self.hover = None;
        }
        if self.focus.as_deref() == Some(key) {
            self.focus = None;
        }
        if self.pressed.as_deref() == Some(key) {
            self.pressed = None;
        }
        if self.run.as_ref().is_some_and(|run| run.key == key) {
            self.run = None;
        }
        self.search_delay = 0;
    }

    pub(crate) fn forget_records(&mut self) {
        let keys: Vec<String> = self
            .lives
            .borrow()
            .keys()
            .chain(self.geometry.keys())
            .chain(self.marks.borrow().keys())
            .chain(self.rest.keys())
            .cloned()
            .filter(|key| key.starts_with("record-"))
            .collect();
        for key in keys {
            self.forget(&key);
        }
        if self
            .hover
            .as_deref()
            .is_some_and(|key| key.starts_with("record-"))
        {
            self.hover = None;
        }
        if self
            .focus
            .as_deref()
            .is_some_and(|key| key.starts_with("record-"))
        {
            self.focus = None;
        }
        if self
            .pressed
            .as_deref()
            .is_some_and(|key| key.starts_with("record-"))
        {
            self.pressed = None;
        }
        if self
            .run
            .as_ref()
            .is_some_and(|run| run.key.starts_with("record-"))
        {
            self.run = None;
        }
    }

    pub(crate) fn hover_changed(&mut self, key: &str, hovered: bool) {
        if hovered {
            self.hover = Some(key.to_owned());
        } else if self.hover.as_deref() == Some(key) {
            self.hover = None;
        }
    }

    pub(crate) fn focus_changed(&mut self, key: &str, focused: bool) {
        if focused {
            self.focus = Some(key.to_owned());
        } else if self.focus.as_deref() == Some(key) {
            self.focus = None;
        }
    }

    fn desired(&self) -> Option<String> {
        self.hover.clone().or_else(|| self.focus.clone())
    }

    fn hidden(&self, key: &str) -> Option<f32> {
        let geometry = self.geometry.get(key)?;
        let viewport = geometry.viewport?;
        let content = geometry.content?;
        Some((content[2] - viewport[2]).max(0.0))
    }

    fn viewport_metrics(&self, key: &str) -> (f32, f32) {
        self.geometry
            .get(key)
            .and_then(|geometry| geometry.viewport)
            .map_or((0.0, 19.0), |viewport| (viewport[2], viewport[3]))
    }

    fn apply_lives(&self, key: &str, offset_x: f32, hidden: f32) {
        let (viewport_w, height) = self.viewport_metrics(key);
        let lives = self.lives_for(key);
        let hidden = hidden.max(0.0);
        let x = offset_x.clamp(0.0, hidden);
        let left_w = x.min(FLOW_FADE);
        let right_w = (hidden - x).min(FLOW_FADE);
        lives.offset.set([-x, 0.0]);
        lives.left_rect.set([0.0, 0.0, left_w, height]);
        lives
            .right_rect
            .set([viewport_w - right_w, 0.0, right_w, height]);
        lives.left_opacity.set(if left_w > 0.0 { 1.0 } else { 0.0 });
        lives
            .right_opacity
            .set(if right_w > 0.0 { 1.0 } else { 0.0 });
    }

    fn apply_rest(&self, key: &str, tx: &mut Tx) {
        let Some(hidden) = self.hidden(key) else {
            self.apply_lives(key, 0.0, 0.0);
            return;
        };
        let base = self
            .rest
            .get(key)
            .copied()
            .unwrap_or(0.0)
            .clamp(0.0, hidden);
        self.apply_lives(key, base, hidden);
        tx.live_only();
    }

    fn all_rest(&self) {
        let keys: Vec<String> = self.geometry.keys().cloned().collect();
        for key in keys {
            if let Some(hidden) = self.hidden(&key) {
                let base = self
                    .rest
                    .get(&key)
                    .copied()
                    .unwrap_or(0.0)
                    .clamp(0.0, hidden);
                self.apply_lives(&key, base, hidden);
            }
        }
    }

    pub(crate) fn invalidate_rest(&mut self) {
        self.rest.clear();
        self.marks.borrow_mut().clear();
        self.search_delay = 2;
        self.run = None;
        self.all_rest();
    }

    pub(crate) fn viewport_layout(&mut self, key: &str, rect: [f32; 4], tx: &mut Tx) {
        let normalized = [rect[0], 0.0, rect[2], rect[3]];
        let changed = {
            let geometry = self.geometry.entry(key.to_owned()).or_default();
            if geometry.viewport.is_none_or(|old| {
                (old[0] - rect[0]).abs() > 0.25
                    || (old[2] - rect[2]).abs() > 0.25
                    || (old[3] - rect[3]).abs() > 0.25
            }) {
                geometry.viewport = Some(normalized);
                true
            } else {
                false
            }
        };
        if changed {
            self.layout_changed(key, tx);
        }
    }

    pub(crate) fn content_layout(&mut self, key: &str, rect: [f32; 4], tx: &mut Tx) {
        let normalized = [rect[0], 0.0, rect[2], rect[3]];
        let changed = {
            let geometry = self.geometry.entry(key.to_owned()).or_default();
            if geometry
                .content
                .is_none_or(|old| (old[2] - rect[2]).abs() > 0.25)
            {
                geometry.content = Some(normalized);
                true
            } else {
                false
            }
        };
        if changed {
            self.layout_changed(key, tx);
        }
    }

    fn layout_changed(&mut self, key: &str, tx: &mut Tx) {
        let running_here = self.run.as_ref().is_some_and(|run| run.key == key);
        if running_here {
            return;
        }
        self.apply_rest(key, tx);
        if !self.rest.is_empty() && self.hidden(key).is_some() {
            self.search_delay = 2;
            self.schedule(tx, FLOW_FRAME);
        }
        if self.desired().as_deref() == Some(key) {
            self.schedule(tx, Duration::from_millis(1));
        }
    }

    pub(crate) fn measured_mark(&mut self, row_key: &str, rect: Option<[f32; 4]>, tx: &mut Tx) {
        let Some([mark_x, _, mark_w, _]) = rect else {
            return;
        };
        let Some(geometry) = self.geometry.get(row_key) else {
            return;
        };
        let (Some(viewport), Some(content)) = (geometry.viewport, geometry.content) else {
            return;
        };
        let viewport_w = viewport[2];
        let hidden = (content[2] - viewport_w).max(0.0);
        if hidden <= 0.5 {
            return;
        }
        let raw_right = (mark_x - viewport[0]) + mark_w;
        let needed = (raw_right + FLOW_FADE - viewport_w).min(hidden);
        if needed <= 0.5 {
            return;
        }
        let entry = self.rest.entry(row_key.to_owned()).or_insert(needed);
        if needed < *entry {
            *entry = needed;
        }
        self.apply_rest(row_key, tx);
    }

    fn measure_rest(&mut self, tx: &mut Tx) {
        let entries: Vec<(String, Vec<String>)> = self
            .marks
            .borrow()
            .iter()
            .map(|(key, marks)| (key.clone(), marks.clone()))
            .collect();
        let mut asked = false;
        for (row_key, marks) in entries {
            for mark_key in marks {
                asked = true;
                let row = row_key.clone();
                tx.read_layout(
                    mark_key,
                    move |state: &mut crate::app::UiState, rect, tx| {
                        state.flow.measured_mark(&row, rect, tx);
                    },
                );
            }
        }
        if asked {
            self.schedule(tx, FLOW_FRAME);
        }
    }

    #[cfg(test)]
    pub(crate) fn offset_for(&self, key: &str) -> f32 {
        -self.lives_for(key).offset.get()[0]
    }

    #[cfg(test)]
    pub(crate) fn offset_if_present(&self, key: &str) -> Option<f32> {
        self.lives
            .borrow()
            .get(key)
            .map(|lives| -lives.offset.get()[0])
    }

    #[cfg(test)]
    pub(crate) fn fades_for(&self, key: &str) -> (f32, f32) {
        let lives = self.lives_for(key);
        (lives.left_rect.get()[2], lives.right_rect.get()[2])
    }

    #[cfg(test)]
    pub(crate) fn tracks(&self, key: &str) -> bool {
        self.lives.borrow().contains_key(key)
            || self.geometry.contains_key(key)
            || self.marks.borrow().contains_key(key)
            || self.rest.contains_key(key)
    }

    #[cfg(test)]
    pub(crate) fn last_wake(&self) -> Option<Duration> {
        self.last_wake.get()
    }

    #[cfg(test)]
    pub(crate) fn tracked_count(&self) -> usize {
        let mut keys: std::collections::BTreeSet<String> = self
            .geometry
            .keys()
            .cloned()
            .chain(self.marks.borrow().keys().cloned())
            .chain(self.rest.keys().cloned())
            .collect();
        keys.extend(self.lives.borrow().keys().cloned());
        keys.len()
    }

    fn schedule(&self, tx: &mut Tx, delay: Duration) {
        tx.wake_after(delay);
        #[cfg(test)]
        self.last_wake.set(Some(delay));
    }

    pub(crate) fn reset(&mut self) {
        self.hover = None;
        self.focus = None;
        self.pressed = None;
        self.run = None;
        self.rest.clear();
        self.marks.borrow_mut().clear();
        self.geometry.clear();
        self.lives.borrow_mut().clear();
        self.search_delay = 0;
        self.capture = None;
    }

    pub(crate) fn capture_freeze(&mut self, key: &str, fraction: f32) {
        self.capture = Some((key.to_owned(), fraction));
        if let Some(hidden) = self.hidden(key) {
            self.apply_lives(key, hidden * fraction.clamp(0.0, 1.0), hidden);
        }
    }

    pub(crate) fn capture_clear(&mut self) {
        self.capture = None;
        self.hover = None;
        self.focus = None;
        self.run = None;
        self.all_rest();
    }

    pub(crate) fn advance(&mut self, now: Instant, tx: &mut Tx) {
        #[cfg(test)]
        self.last_wake.set(None);
        if self.search_delay > 0 {
            self.search_delay -= 1;
            if self.search_delay > 0 {
                self.schedule(tx, FLOW_FRAME);
            } else {
                self.measure_rest(tx);
            }
        }
        if let Some((key, fraction)) = self.capture.clone() {
            if let Some(hidden) = self.hidden(&key) {
                self.apply_lives(&key, hidden * fraction.clamp(0.0, 1.0), hidden);
            }
            return;
        }
        if self.reduced_motion.get() {
            if let Some(run) = self.run.take() {
                self.apply_rest(&run.key, tx);
            }
            return;
        }
        let desired = self.desired();
        let running_key = self.run.as_ref().map(|run| run.key.clone());
        if running_key != desired {
            if let Some(run) = self.run.take() {
                self.apply_rest(&run.key, tx);
            }
            if let Some(key) = desired {
                match self.hidden(&key) {
                    Some(hidden) if hidden > 0.5 => {
                        let base = self
                            .rest
                            .get(&key)
                            .copied()
                            .unwrap_or(0.0)
                            .clamp(0.0, hidden);
                        if hidden - base > 0.5 {
                            self.run = Some(FlowRun {
                                key: key.clone(),
                                started: now,
                                base,
                            });
                            self.apply_lives(&key, base, hidden);
                            self.schedule(tx, FLOW_HEAD);
                        } else {
                            self.apply_rest(&key, tx);
                        }
                    }
                    Some(_) => {
                        self.apply_rest(&key, tx);
                    }
                    None => tx.wake_after(FLOW_FRAME),
                }
            }
            return;
        }
        let Some((key, base, started)) = self
            .run
            .as_ref()
            .map(|run| (run.key.clone(), run.base, run.started))
        else {
            return;
        };
        let Some(hidden) = self.hidden(&key) else {
            return;
        };
        if hidden <= 0.5 {
            self.run = None;
            self.apply_lives(&key, 0.0, 0.0);
            return;
        }
        let base = base.min(hidden);
        let travel = (hidden - base).max(0.0);
        if travel <= 0.5 {
            self.run = None;
            self.apply_lives(&key, base, hidden);
            return;
        }
        let elapsed = now.saturating_duration_since(started).as_secs_f64();
        let head = FLOW_HEAD.as_secs_f64();
        let out = f64::from(travel) / f64::from(FLOW_SPEED);
        let tail = FLOW_TAIL.as_secs_f64();
        let back = FLOW_BACK.as_secs_f64();
        let cycle = head + out + tail + back;
        let phase = elapsed % cycle;
        let frame = FLOW_FRAME.as_secs_f64();
        let (x, wait) = if phase < head {
            (base, Some((head - phase).max(0.001)))
        } else if phase < head + out {
            let progress = (phase - head) / out;
            (
                base + travel * progress as f32,
                Some(frame.min(head + out - phase)),
            )
        } else if phase < head + out + tail {
            (hidden, Some((head + out + tail - phase).max(0.001)))
        } else {
            let progress = (phase - head - out - tail) / back;
            (
                hidden - travel * progress as f32,
                Some(frame.min(cycle - phase)),
            )
        };
        self.apply_lives(&key, x, hidden);
        if let Some(delay) = wait
            && delay > 0.0
        {
            self.schedule(tx, Duration::from_secs_f64(delay));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flow_with(hidden: f32) -> FlowState {
        let mut flow = FlowState::new();
        let mut tx = Tx::default();
        flow.viewport_layout("row", [10.0, 0.0, 200.0, 19.0], &mut tx);
        flow.content_layout("row", [10.0, 0.0, 200.0 + hidden, 19.0], &mut tx);
        flow
    }

    fn offset(flow: &FlowState) -> f32 {
        -flow.lives_for("row").offset.get()[0]
    }

    fn left(flow: &FlowState) -> f32 {
        flow.lives_for("row").left_rect.get()[2]
    }

    fn right(flow: &FlowState) -> f32 {
        flow.lives_for("row").right_rect.get()[2]
    }

    #[test]
    fn a_long_name_waits_moves_holds_and_comes_back_on_the_mock_timing() {
        let mut flow = flow_with(100.0);
        flow.hover_changed("row", true);
        let start = Instant::now();
        let mut tx = Tx::default();
        flow.advance(start, &mut tx);
        assert_eq!(offset(&flow), 0.0);
        let wake = flow.last_wake.get().expect("wait wake");
        assert!((wake.as_millis() as i64 - 500).abs() <= 2, "{wake:?}");
        assert_eq!(left(&flow), 0.0);
        assert_eq!(right(&flow), 36.0);

        let at = |millis: u64| start + Duration::from_millis(millis);
        let mut tx = Tx::default();
        flow.advance(at(500), &mut tx);
        assert_eq!(offset(&flow), 0.0);
        assert!(flow.last_wake.get().is_some());

        flow.advance(at(500 + 833), &mut Tx::default());
        let halfway = offset(&flow);
        assert!((halfway - 50.0).abs() < 1.5, "halfway {halfway}");
        assert!(left(&flow) > 0.0 && left(&flow) <= 36.0);
        assert!(right(&flow) > 0.0 && right(&flow) <= 36.0);

        let end = 500 + 1667 + 20;
        flow.advance(at(end), &mut Tx::default());
        assert!((offset(&flow) - 100.0).abs() < 2.0, "end {}", offset(&flow));
        assert_eq!(left(&flow), 36.0);
        assert_eq!(right(&flow), 0.0);
        let mut tx = Tx::default();
        flow.advance(at(end + 200), &mut tx);
        let wake = flow.last_wake.get().expect("hold wake");
        assert!(
            wake >= Duration::from_millis(700),
            "hold woke early: {wake:?}"
        );
        assert!((offset(&flow) - 100.0).abs() < 2.0);

        let back_start = 500 + 1667 + 1000;
        flow.advance(at(back_start), &mut Tx::default());
        assert!((offset(&flow) - 100.0).abs() < 2.5);
        flow.advance(at(back_start + 125), &mut Tx::default());
        let half_back = offset(&flow);
        assert!((half_back - 50.0).abs() < 2.0, "back {half_back}");
        flow.advance(at(back_start + 260), &mut Tx::default());
        assert!(offset(&flow) < 1.0, "back end {}", offset(&flow));
        assert_eq!(left(&flow), 0.0);
        assert_eq!(right(&flow), 36.0);
    }

    #[test]
    fn a_fitting_name_never_moves_and_asks_for_no_frames() {
        let mut flow = flow_with(0.0);
        flow.hover_changed("row", true);
        let mut tx = Tx::default();
        flow.advance(Instant::now(), &mut tx);
        assert_eq!(offset(&flow), 0.0);
        assert_eq!(left(&flow), 0.0);
        assert_eq!(right(&flow), 0.0);
        assert_eq!(flow.last_wake.get(), None);
    }

    #[test]
    fn leaving_stops_at_once_at_the_start() {
        let mut flow = flow_with(100.0);
        flow.hover_changed("row", true);
        let start = Instant::now();
        flow.advance(start, &mut Tx::default());
        flow.advance(start + Duration::from_millis(800), &mut Tx::default());
        assert!(offset(&flow) > 10.0);
        flow.hover_changed("row", false);
        let mut tx = Tx::default();
        flow.advance(start + Duration::from_millis(850), &mut tx);
        assert_eq!(offset(&flow), 0.0);
        assert_eq!(left(&flow), 0.0);
        assert_eq!(right(&flow), 36.0);
        assert_eq!(flow.last_wake.get(), None);
    }

    #[test]
    fn reduced_motion_never_moves() {
        let mut flow = flow_with(100.0);
        flow.set_reduced_motion(true);
        flow.hover_changed("row", true);
        let mut tx = Tx::default();
        flow.advance(Instant::now(), &mut tx);
        assert_eq!(offset(&flow), 0.0);
        assert_eq!(flow.last_wake.get(), None);
    }

    #[test]
    fn a_hidden_search_hit_rests_where_its_right_edge_is_not_faded() {
        let mut flow = flow_with(100.0);
        let mut tx = Tx::default();
        flow.measured_mark("row", Some([10.0 + 150.0, 0.0, 40.0, 19.0]), &mut tx);
        assert_eq!(offset(&flow), 26.0);
        assert_eq!(left(&flow), 26.0);
        assert_eq!(right(&flow), 36.0);
        assert_eq!(flow.lives_for("row").left_rect.get()[0], 0.0);
        assert_eq!(flow.lives_for("row").right_rect.get()[0], 164.0);

        flow.hover_changed("row", true);
        let start = Instant::now();
        flow.advance(start, &mut Tx::default());
        flow.advance(start + Duration::from_millis(500 + 600), &mut Tx::default());
        assert!(offset(&flow) > 26.0);
        flow.hover_changed("row", false);
        flow.advance(start + Duration::from_millis(1300), &mut Tx::default());
        assert_eq!(offset(&flow), 26.0);
    }
}
