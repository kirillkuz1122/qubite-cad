//! Адаптивный темп кадров без привязки к egui/WGPU: быстрый таргет
//! ограничен 30 кадрами/с, дорогой после кадра оставляет время интерфейсу.
use std::time::{Duration, Instant};

const MIN_PERIOD: Duration = Duration::from_nanos(33_333_334);
const MIN_COOLDOWN: Duration = Duration::from_millis(4);
const MAX_COOLDOWN: Duration = Duration::from_millis(250);
const RESET_AFTER_IDLE: Duration = Duration::from_millis(750);

#[derive(Debug, PartialEq, Eq)]
pub(super) enum FrameDecision {
    Idle,
    Wait(Duration),
    Render,
}

#[derive(Default)]
pub(super) struct FramePacer {
    finished_at: Option<Instant>,
    recent_cost: Duration,
    cooldown: Duration,
}

impl FramePacer {
    /// Решение в момент UI-прохода. Нечего рисовать — не будим окно таймером.
    pub(super) fn decision(&self, dirty: bool, now: Instant) -> FrameDecision {
        if !dirty {
            return FrameDecision::Idle;
        }
        let remaining = self.finished_at.map_or(Duration::ZERO, |finished| {
            self.cooldown
                .saturating_sub(now.saturating_duration_since(finished))
        });
        if remaining.is_zero() {
            FrameDecision::Render
        } else {
            FrameDecision::Wait(remaining)
        }
    }

    /// Сразу реагируем на рост стоимости; после быстрого кадра постепенно
    /// возвращаем темп (3/4 от прошлой оценки), чтобы не прыгать туда-сюда.
    /// При стабильно дорогом кадре пауза примерно равна времени рендера.
    pub(super) fn record(&mut self, started: Instant, finished: Instant) {
        let cost = finished.saturating_duration_since(started);
        let previous = match self.finished_at {
            Some(last) if started.saturating_duration_since(last) < RESET_AFTER_IDLE => {
                self.recent_cost.saturating_sub(self.recent_cost / 4)
            }
            _ => Duration::ZERO,
        };
        let estimate = previous.max(cost);
        // Предел не блокирует ввод надолго после особенно дорогого кадра.
        // Время самого синхронного рендера, конечно, этим не ограничивается.
        self.cooldown = MIN_PERIOD
            .max(estimate.saturating_mul(2))
            .saturating_sub(cost)
            .clamp(MIN_COOLDOWN, MAX_COOLDOWN);
        self.recent_cost = estimate.min(MAX_COOLDOWN);
        self.finished_at = Some(finished);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    #[test]
    fn idle_does_not_schedule_a_frame_and_first_dirty_frame_is_immediate() {
        let now = Instant::now();
        let mut pacer = FramePacer::default();
        assert_eq!(pacer.decision(false, now), FrameDecision::Idle);
        assert_eq!(pacer.decision(true, now), FrameDecision::Render);
        pacer.record(now, now + ms(5));
        assert_eq!(pacer.decision(false, now + ms(10)), FrameDecision::Idle);
        assert_eq!(pacer.decision(false, now + ms(10_000)), FrameDecision::Idle);
        assert_eq!(
            pacer.decision(true, now + ms(10_000)),
            FrameDecision::Render
        );
    }

    #[test]
    fn fast_frame_is_paced_to_thirty_but_dirty_frame_is_not_discarded() {
        let t = Instant::now();
        let mut pacer = FramePacer::default();
        pacer.record(t, t + ms(5));
        assert_eq!(
            pacer.decision(true, t + ms(20)),
            FrameDecision::Wait(MIN_PERIOD - ms(20))
        );
        assert_eq!(pacer.decision(true, t + MIN_PERIOD), FrameDecision::Render);
    }

    #[test]
    fn slower_frames_get_cooldown_and_single_spike_recovers() {
        let t = Instant::now();
        let mut pacer = FramePacer::default();
        pacer.record(t, t + ms(80));
        assert_eq!(
            pacer.decision(true, t + ms(100)),
            FrameDecision::Wait(ms(60))
        );
        pacer.record(t + ms(160), t + ms(165));
        assert_eq!(
            pacer.decision(true, t + ms(165)),
            FrameDecision::Wait(ms(115))
        );
        pacer.record(t + ms(1_000), t + ms(1_005));
        assert_eq!(
            pacer.decision(true, t + ms(1_005)),
            FrameDecision::Wait(MIN_PERIOD - ms(5))
        );
    }

    #[test]
    fn extreme_cost_cannot_force_a_longer_pause_than_the_safety_cap() {
        let t = Instant::now();
        let mut pacer = FramePacer::default();
        pacer.record(t, t + ms(400));
        assert_eq!(
            pacer.decision(true, t + ms(400)),
            FrameDecision::Wait(ms(250))
        );
        assert_eq!(pacer.decision(true, t + ms(650)), FrameDecision::Render);
    }
}
