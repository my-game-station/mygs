//! The latest one-second receiver snapshot, copied by JNI on demand.
use mss_transport::StreamNetworkStats;
use serde::Serialize;

#[derive(Clone, Copy, Default, Serialize)]
pub(crate) struct Snapshot {
    #[serde(flatten)]
    network: StreamNetworkStats,
    cpu_cores: Option<f64>,
    /// The host's UDP blocked notice came; absent otherwise.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    udp_blocked: bool,
}

impl Snapshot {
    pub(crate) fn new(
        mut network: StreamNetworkStats,
        queue_drops: u64,
        cpu_cores: Option<f64>,
        udp_blocked: bool,
    ) -> Self {
        network.dropped_frames += queue_drops;
        Self {
            network,
            cpu_cores,
            udp_blocked,
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn jni_snapshot_maps_native_counters() {
        let snapshot = super::Snapshot::new(
            mss_transport::StreamNetworkStats {
                udp: true,
                bitrate_mbps: 20.0,
                repaired_frames: 2,
                dropped_frames: 3,
                late_frames: 4,
                loss_percent: Some(1.0),
                total_loss_percent: Some(2.0),
                kernel_drops: Some(5),
                capture_ms: Some(2.5),
                host_ms: Some(4.5),
                rtt_ms: Some(12.0),
                loss_period_secs: Some(300),
            },
            7,
            Some(0.6),
            false,
        );
        let value = serde_json::to_value(snapshot).unwrap();
        assert_eq!(
            value,
            serde_json::json!({"udp":true,"bitrate_mbps":20.0,"repaired_frames":2,
            "dropped_frames":10,"late_frames":4,"loss_percent":1.0,"total_loss_percent":2.0,"kernel_drops":5,
            "capture_ms":2.5,"host_ms":4.5,"rtt_ms":12.0,"loss_period_secs":300,"cpu_cores":0.6})
        );
        let blocked = super::Snapshot::new(Default::default(), 0, None, true);
        assert_eq!(serde_json::to_value(blocked).unwrap()["udp_blocked"], true);
        // The app shows the host's own words for it.
        let kt = include_str!("../../core/src/main/java/app/mygs/core/stream/StreamSummary.kt");
        assert!(kt.contains(mss_transport::UDP_BLOCKED_TEXT));
    }
}
