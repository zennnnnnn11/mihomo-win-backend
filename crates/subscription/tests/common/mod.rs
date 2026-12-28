use mihomo_subscription::RuntimeSettings;

pub(crate) type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

pub(crate) fn settings() -> serde_json::Result<RuntimeSettings> {
    serde_json::from_value(serde_json::json!({
        "mixed_port": 7890,
        "primary_dns": "1.1.1.1"
    }))
}
