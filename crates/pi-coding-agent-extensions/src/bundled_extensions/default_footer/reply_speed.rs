use pi_agent_core::agent::AgentMessage;
use pi_ai::types::StopReason;

const MILLISECONDS_PER_SECOND: f64 = 1000.0;

#[derive(Debug, Default)]
pub(super) struct ReplySpeed {
    first_update_at: Option<f64>,
    tokens_per_second: Option<f64>,
}

impl ReplySpeed {
    pub(super) fn get(&self) -> Option<f64> {
        self.tokens_per_second
    }

    pub(super) fn record_update(&mut self, message: &AgentMessage, now_millis: f64) {
        if matches!(message, AgentMessage::Assistant(_)) && self.first_update_at.is_none() {
            self.first_update_at = Some(now_millis);
        }
    }

    pub(super) fn record_end(&mut self, message: &AgentMessage, now_millis: f64) -> bool {
        let AgentMessage::Assistant(message) = message else {
            return false;
        };
        let Some(started_at) = self.first_update_at.take() else {
            return false;
        };
        let elapsed_millis = now_millis - started_at;
        let finished = !matches!(message.stop_reason, StopReason::Error | StopReason::Aborted);
        let has_positive_duration = elapsed_millis > 0.0;
        let has_output_tokens = message.usage.output > 0.0;
        if !finished || !has_positive_duration || !has_output_tokens {
            return false;
        }
        self.tokens_per_second = Some(message.usage.output / (elapsed_millis / MILLISECONDS_PER_SECOND));
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pi_ai::types::AssistantMessage;

    fn assistant_message(output: f64, stop_reason: StopReason) -> AgentMessage {
        let mut message = AssistantMessage::empty("openai-responses", "openai", "test-model", 1.0);
        message.usage.output = output;
        message.stop_reason = stop_reason;
        AgentMessage::Assistant(Box::new(message))
    }

    #[test]
    fn measures_only_streamed_successful_output_and_retains_the_last_speed_on_failure() {
        let mut speed = ReplySpeed::default();
        assert!(!speed.record_end(&assistant_message(10.0, StopReason::Stop), 1_000.0));
        assert_eq!(speed.get(), None);

        speed.record_update(&assistant_message(0.0, StopReason::Stop), 4_000.0);
        speed.record_update(&assistant_message(50.0, StopReason::Stop), 5_000.0);
        assert!(speed.record_end(&assistant_message(84.0, StopReason::Stop), 6_000.0));
        assert_eq!(speed.get(), Some(42.0));

        speed.record_update(&assistant_message(10.0, StopReason::Aborted), 10_000.0);
        assert!(!speed.record_end(&assistant_message(10.0, StopReason::Aborted), 20_000.0));
        assert_eq!(speed.get(), Some(42.0));

        speed.record_update(&assistant_message(1.0, StopReason::Stop), 30_000.0);
        assert!(speed.record_end(&assistant_message(150.0, StopReason::Stop), 31_000.0));
        assert_eq!(speed.get(), Some(150.0));
    }

    #[test]
    fn ignores_failed_zero_duration_and_zero_output_replies() {
        let mut speed = ReplySpeed::default();
        for (output, stop_reason, end_millis) in [
            (10.0, StopReason::Error, 2_000.0),
            (10.0, StopReason::Stop, 1_000.0),
            (0.0, StopReason::Stop, 2_000.0),
        ] {
            speed.record_update(&assistant_message(1.0, stop_reason), 1_000.0);
            assert!(!speed.record_end(&assistant_message(output, stop_reason), end_millis));
            assert_eq!(speed.get(), None);
        }
    }
}
