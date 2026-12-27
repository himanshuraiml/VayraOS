//! Damage-tracked compositor helper & variable refresh policy (`no_std`).
//!
//! Redraws only dirty pixel rectangles (e.g., blinking cursor <1% of screen)
//! and scales display refresh rate smoothly (120 Hz active -> 10 Hz static).

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DamageRect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

impl DamageRect {
    pub const fn area(self) -> u64 {
        (self.width as u64) * (self.height as u64)
    }

    pub const fn union(self, other: Self) -> Self {
        let min_x = if self.x < other.x { self.x } else { other.x };
        let min_y = if self.y < other.y { self.y } else { other.y };
        let max_x = {
            let a = self.x + self.width;
            let b = other.x + other.width;
            if a > b { a } else { b }
        };
        let max_y = {
            let a = self.y + self.height;
            let b = other.y + other.height;
            if a > b { a } else { b }
        };
        Self {
            x: min_x,
            y: min_y,
            width: max_x - min_x,
            height: max_y - min_y,
        }
    }
}

pub struct DamageTracker {
    screen_w: u32,
    screen_h: u32,
    dirty: Option<DamageRect>,
}

impl DamageTracker {
    pub const fn new(screen_w: u32, screen_h: u32) -> Self {
        Self {
            screen_w,
            screen_h,
            dirty: None,
        }
    }

    pub fn mark_dirty(&mut self, rect: DamageRect) {
        self.dirty = Some(match self.dirty {
            Some(existing) => existing.union(rect),
            None => rect,
        });
    }

    pub fn take_dirty(&mut self) -> Option<DamageRect> {
        self.dirty.take()
    }

    /// Returns the percentage of screen pixels covered by `rect` (0..=100).
    pub const fn damage_percent(&self, rect: DamageRect) -> u32 {
        let total = (self.screen_w as u64) * (self.screen_h as u64);
        if total == 0 {
            return 0;
        }
        ((rect.area() * 100) / total) as u32
    }

    /// Target LTPO display refresh rate (Hz) based on UI activity.
    pub const fn target_refresh_hz(is_animating: bool, has_damage: bool) -> u32 {
        if is_animating {
            120
        } else if has_damage {
            60
        } else {
            10 // Static reading / idle screen
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blinking_cursor_redraws_less_than_one_percent_of_screen() {
        let mut tracker = DamageTracker::new(640, 480);
        // 2x16 px cursor = 32 px out of 307,200 px (<0.02%).
        tracker.mark_dirty(DamageRect {
            x: 120,
            y: 80,
            width: 2,
            height: 16,
        });
        let rect = tracker.take_dirty().expect("dirty rect present");
        assert_eq!(tracker.damage_percent(rect), 0);
        assert_eq!(DamageTracker::target_refresh_hz(false, true), 60);
        assert_eq!(DamageTracker::target_refresh_hz(false, false), 10);
        assert_eq!(DamageTracker::target_refresh_hz(true, true), 120);
    }
}
