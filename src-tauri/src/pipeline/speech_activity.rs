use std::sync::atomic::{AtomicU8, Ordering};

/// 每场录音独有。两个 worker 只置位,不锁、不分配、不传音频/文稿到浮窗。
/// 主窗口隐藏时电平事件会被关掉,所以不能依赖 UI 电平判断是否仍在采集。
#[derive(Default)]
pub struct SpeechActivity(AtomicU8);

impl SpeechActivity {
    pub fn frame(&self, speech: bool) {
        self.0.fetch_or(if speech { 2 } else { 1 }, Ordering::Relaxed);
    }

    // 云端模式下分段器只转发帧,以服务端返回的非空预览和定稿作为人声信号。
    pub fn transcript(&self, text: &str) {
        if !text.trim().is_empty() {
            self.frame(true);
        }
    }

    pub fn take(&self) -> &'static str {
        match self.0.swap(0, Ordering::Relaxed) {
            0 => "missing",
            1 => "quiet",
            _ => "speech",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn either_track_has_priority_over_quiet_frames() {
        let audio = SpeechActivity::default();
        audio.frame(false);
        audio.frame(true);
        audio.frame(false);
        assert_eq!(audio.take(), "speech");
        assert_eq!(audio.take(), "missing");
        audio.frame(false);
        assert_eq!(audio.take(), "quiet");
    }

    #[test]
    fn empty_captions_are_not_speech_and_sessions_are_independent() {
        let audio = SpeechActivity::default();
        audio.transcript("  ");
        assert_eq!(audio.take(), "missing");
        audio.transcript("有声音");
        assert_eq!(SpeechActivity::default().take(), "missing");
        assert_eq!(audio.take(), "speech");
    }
}
