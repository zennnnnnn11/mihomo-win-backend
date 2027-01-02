//! Transient read models. Never include configuration text in Debug or snapshots.
use mihomo_backend::{
    ConfigName,
    controller::{DnsAnswer, DnsRecordType as Kind, DnsResponse, valid_dns},
};
use std::fmt::Write;
use unicode_width::UnicodeWidthStr;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Source {
    Effective,
    Raw,
    Base,
}

impl Source {
    pub(crate) const fn index(self) -> usize {
        match self {
            Self::Effective => 0,
            Self::Raw => 1,
            Self::Base => 2,
        }
    }

    pub(crate) const fn pos(self) -> f32 {
        match self {
            Self::Effective => 0.,
            Self::Raw => 1.,
            Self::Base => 2.,
        }
    }

    pub(crate) const fn from_index(index: usize) -> Self {
        match index {
            0 => Self::Effective,
            1 => Self::Raw,
            _ => Self::Base,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Operation {
    View(usize),
    ViewSource(usize, Source),
    ViewBase,
    Source(Source),
    Dns,
    Kind(Kind),
    Query,
    Copy,
    CopyAnswer(usize),
}

pub(crate) enum Load<T> {
    Idle,
    Loading,
    Ready(T),
    Error(&'static str),
}
impl<T> From<Result<T, &'static str>> for Load<T> {
    fn from(value: Result<T, &'static str>) -> Self {
        match value {
            Ok(data) => Self::Ready(data),
            Err(message) => Self::Error(message),
        }
    }
}

pub(crate) struct Viewer {
    pub(crate) name: Option<ConfigName>,
    pub(crate) display: String,
    pub(crate) source: Source,
    pub(crate) data: Load<Document>,
}

/// Byte offsets preserve exact clipboard contents including CRLF. Very long lines
/// get sparse column checkpoints so panning never shapes an entire inline blob.
pub(crate) struct Document {
    pub(crate) text: String,
    starts: Vec<usize>,
    checkpoints: Vec<(usize, usize)>,
    pub(crate) columns: usize,
}

impl Document {
    const CHUNK: usize = 512;
    pub(crate) fn new(text: String) -> Self {
        let mut starts = Vec::new();
        let mut checkpoints = Vec::new();
        let mut columns = 0;
        let mut offset = 0;
        for line in text.split('\n') {
            starts.push(offset);
            let base = offset;
            offset += line.len() + 1;
            let line = line.trim_end_matches('\r');
            let mut width = 0;
            let mut start = 0;
            while start < line.len() {
                if start > 0 {
                    checkpoints.push((base + start, width));
                }
                let end = line.floor_char_boundary(start + Self::CHUNK);
                let part = &line[start..end];
                width += part.width();
                start = end;
            }
            columns = columns.max(width);
        }
        Self {
            text,
            starts,
            checkpoints,
            columns,
        }
    }
    pub(crate) fn len(&self) -> usize {
        self.starts.len()
    }
    pub(crate) fn fragment(&self, line: usize, before: impl Fn(usize) -> bool) -> (usize, &str) {
        let Some(&start) = self.starts.get(line) else {
            return (0, "");
        };
        let end = self.starts.get(line + 1).map_or(self.text.len(), |n| n - 1);
        let mut first = (start, 0);
        if end - start > Self::CHUNK {
            let i = self
                .checkpoints
                .partition_point(|&(byte, col)| byte < start || (byte < end && before(col)));
            if let Some(&checkpoint) = i.checked_sub(1).and_then(|j| self.checkpoints.get(j))
                && checkpoint.0 >= start
            {
                first = checkpoint;
            }
        }
        let stop = self
            .text
            .floor_char_boundary((first.0 + Self::CHUNK * 3).min(end));
        (first.1, self.text[first.0..stop].trim_end_matches('\r'))
    }
}

pub(crate) const TYPES: [(Kind, &str, u16); 11] = [
    (Kind::A, "A", 1),
    (Kind::Aaaa, "AAAA", 28),
    (Kind::Cname, "CNAME", 5),
    (Kind::Txt, "TXT", 16),
    (Kind::Https, "HTTPS", 65),
    (Kind::Mx, "MX", 15),
    (Kind::Ns, "NS", 2),
    (Kind::Ptr, "PTR", 12),
    (Kind::Soa, "SOA", 6),
    (Kind::Srv, "SRV", 33),
    (Kind::Svcb, "SVCB", 64),
];

pub(crate) struct Lookup {
    pub(crate) kind: Kind,
    pub(crate) submitted: Option<String>,
    pub(crate) data: Load<DnsResponse>,
}
impl Default for Lookup {
    fn default() -> Self {
        Self {
            kind: Kind::A,
            submitted: None,
            data: Load::Idle,
        }
    }
}
pub(crate) const STOPPED: &str = "请先启动内核，再查询 DNS。";
pub(crate) const INVALID: &str = "请输入有效域名，国际化域名请使用 Punycode。";

impl Lookup {
    pub(crate) fn invalidate(&mut self) {
        self.submitted = None;
        self.data = Load::Idle;
    }
    pub(crate) fn begin(&mut self, input: &str, running: bool) -> Option<String> {
        if matches!(self.data, Load::Loading) {
            return None;
        }
        self.submitted = Some(input.to_owned());
        self.data = if !running {
            Load::Error(STOPPED)
        } else if !valid_dns(input) {
            Load::Error(INVALID)
        } else {
            Load::Loading
        };
        matches!(self.data, Load::Loading).then(|| input.to_owned())
    }
}

pub(crate) fn status(result: &DnsResponse) -> String {
    let label = match result.rcode {
        0 => "NOERROR",
        1 => "FORMERR",
        2 => "SERVFAIL",
        3 => "NXDOMAIN",
        4 => "NOTIMP",
        5 => "REFUSED",
        6 => "YXDOMAIN",
        7 => "YXRRSET",
        8 => "NXRRSET",
        9 => "NOTAUTH",
        10 => "NOTZONE",
        _ => "RCODE",
    };
    format!(
        "{label} ({})  ·  {} 条应答",
        result.rcode,
        result.answers.len()
    )
}
pub(crate) fn empty(rcode: u16) -> &'static str {
    match rcode {
        0 => "查询成功，未找到该类型的记录。",
        3 => "域名不存在，请检查拼写。",
        2 => "解析服务器未能完成查询。",
        _ => "解析服务器没有返回应答记录。",
    }
}
pub(crate) fn record(code: u16) -> String {
    TYPES
        .iter()
        .find(|t| t.2 == code)
        .map_or_else(|| format!("TYPE{code}"), |t| format!("{} ({code})", t.1))
}
pub(crate) fn answer(a: &DnsAnswer) -> String {
    format!(
        "{}\t{}\t{}\t{}",
        a.name,
        a.ttl_seconds,
        record(a.record_type),
        a.data
    )
}
pub(crate) fn report(result: &DnsResponse) -> String {
    let mut text = status(result);
    for item in &result.answers {
        let _ = write!(text, "\n{}", answer(item));
    }
    text
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clipboard_preserves_line_endings_while_long_lines_use_bounded_utf8_windows() {
        let input = format!("first\r\n{}\nlast\n", "东京a".repeat(200_000));
        let doc = Document::new(input.clone());
        assert_eq!(doc.text, input);
        assert_eq!(doc.len(), 4);
        assert_eq!(doc.fragment(0, |_| true), (0, "first"));
        let (start, fragment) = doc.fragment(1, |col| col <= 500_000);
        assert!(start <= 500_000 && start > 499_488);
        assert!(fragment.len() <= 1536 && !fragment.is_empty());
        assert_eq!(doc.fragment(2, |_| true), (0, "last"));
        assert_eq!(doc.fragment(3, |_| true), (0, ""));
    }

    #[test]
    fn domain_boundaries_are_shared_with_service_and_never_leave_invalid_queries_loading() {
        let max = format!("{}{}", ("a".repeat(63) + ".").repeat(3), "b".repeat(61));
        let mut lookup = Lookup::default();
        for (input, allowed) in [
            ("_sip._tcp.example.org.", true),
            ("localhost", true),
            ("xn--fsq.com", true),
            ("", false),
            ("例子.com", false),
            ("a..b", false),
            ("bad-.", false),
            ("-bad", false),
            ("a b", false),
            ("a..", false),
            ("https://example.org", false),
            (&"a".repeat(64), false),
            (&max, true),
            (&format!("{max}a"), false),
        ] {
            assert_eq!(valid_dns(input), allowed);
            assert_eq!(lookup.begin(input, true).is_some(), allowed);
            assert_eq!(matches!(lookup.data, Load::Loading), allowed);
            lookup.invalidate();
        }
        assert!(lookup.begin("example.org", false).is_none());
        assert!(matches!(lookup.data, Load::Error(STOPPED)));
        assert!(lookup.begin("example.org", true).is_some());
        assert!(lookup.begin("example.org", true).is_none());
        lookup.invalidate();
        assert!(lookup.submitted.is_none() && matches!(lookup.data, Load::Idle));
    }

    #[test]
    fn reports_preserve_numeric_types_ttl_and_negative_status() {
        let mut result = DnsResponse {
            rcode: 0,
            answers: vec![DnsAnswer {
                name: "edge.example.".into(),
                record_type: 65432,
                ttl_seconds: u32::MAX,
                data: "opaque value".into(),
            }],
        };
        assert_eq!(
            report(&result),
            "NOERROR (0)  ·  1 条应答\nedge.example.\t4294967295\tTYPE65432\topaque value"
        );
        result.answers.clear();
        for (code, label) in [
            (0, "NOERROR"),
            (2, "SERVFAIL"),
            (3, "NXDOMAIN"),
            (99, "RCODE"),
        ] {
            result.rcode = code;
            assert_eq!(report(&result), format!("{label} ({code})  ·  0 条应答"));
            assert_ne!(empty(code), "");
        }
    }

    #[test]
    fn resetting_overlay_drops_document_and_dns_state() {
        use crate::model::{AppModel, Overlay};
        let mut model = AppModel::new(true, false);
        model.overlay = Overlay::Viewer(Viewer {
            name: Some("profile.yaml".parse().unwrap()),
            display: "sample".into(),
            source: Source::Raw,
            data: Load::Ready(Document::new("secret".into())),
        });
        model.reset_overlay();
        assert!(matches!(model.overlay, Overlay::Closed));
        model.overlay = Overlay::Dns(Lookup {
            kind: Kind::Txt,
            submitted: Some("example.org".into()),
            data: Load::Loading,
        });
        model.reset_overlay();
        assert!(!model.drawer());
    }
}
