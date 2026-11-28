//! Serializes counter and histogram snapshots into the Prometheus text
//! exposition format.
//!
//! The crate deliberately has no dependencies. The Prometheus text format is
//! simple enough that a hand-rolled writer is easier to audit than a
//! dependency tree, and the encoder is small enough that the extra code is
//! not a maintenance burden.
//!
//! # Design decisions
//!
//! * Labels are sorted by name before writing. Prometheus does not require
//!   this, but a stable ordering makes the output diffable and therefore
//!   testable without relying on insertion order.
//! * Histogram buckets are sorted by upper bound. A bucket whose upper bound
//!   is `f64::INFINITY` is written as `+Inf`, which is what the exposition
//!   format expects.
//! * Floating point values are formatted with `{}` rather than `{:?}` so that
//!   `1.0` is written as `1` and `0.5` stays `0.5`. Prometheus accepts both,
//!   but the shorter form is conventional.
//! * A label value containing `"`, `\\` or a newline is escaped. Label names
//!   are validated against `[a-zA-Z_][a-zA-Z0-9_]*` at write time; invalid
//!   names are skipped rather than producing malformed output.

use std::collections::BTreeMap;
use std::fmt::Write as _;

/// A single counter sample: a metric name, a label set and a value.
#[derive(Debug, Clone, PartialEq)]
pub struct Counter {
    name: String,
    help: String,
    labels: BTreeMap<String, String>,
    value: f64,
}

impl Counter {
    /// Create a counter with no labels and a value of zero.
    pub fn new(name: impl Into<String>) -> Self {
        Counter {
            name: name.into(),
            help: String::new(),
            labels: BTreeMap::new(),
            value: 0.0,
        }
    }

    /// Attach a help string. The last value wins.
    pub fn help(mut self, help: impl Into<String>) -> Self {
        self.help = help.into();
        self
    }

    /// Set a label. The last value for a given key wins.
    pub fn label(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.labels.insert(key.into(), value.into());
        self
    }

    /// Set the counter value.
    pub fn value(mut self, value: f64) -> Self {
        self.value = value;
        self
    }

    /// The metric name.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The current value.
    pub fn get_value(&self) -> f64 {
        self.value
    }

    /// Increment the counter by `delta`. Negative deltas are ignored because
    /// Prometheus counters are monotonic; silently clamping is preferable to
    /// panicking inside a metrics hot path.
    pub fn inc_by(&mut self, delta: f64) {
        if delta > 0.0 {
            self.value += delta;
        }
    }
}

/// A histogram bucket: an upper bound and a cumulative count.
#[derive(Debug, Clone, PartialEq)]
pub struct Bucket {
    upper_bound: f64,
    count: u64,
}

impl Bucket {
    /// Create a bucket with the given upper bound and cumulative count.
    pub fn new(upper_bound: f64, count: u64) -> Self {
        Bucket { upper_bound, count }
    }

    /// The inclusive upper bound of the bucket.
    pub fn upper_bound(&self) -> f64 {
        self.upper_bound
    }

    /// The cumulative count of observations less than or equal to the bound.
    pub fn count(&self) -> u64 {
        self.count
    }
}

/// A histogram sample.
#[derive(Debug, Clone, PartialEq)]
pub struct Histogram {
    name: String,
    help: String,
    labels: BTreeMap<String, String>,
    buckets: Vec<Bucket>,
    sum: f64,
    count: u64,
}

impl Histogram {
    /// Create an empty histogram. Buckets must be added with [`Histogram::bucket`].
    pub fn new(name: impl Into<String>) -> Self {
        Histogram {
            name: name.into(),
            help: String::new(),
            labels: BTreeMap::new(),
            buckets: Vec::new(),
            sum: 0.0,
            count: 0,
        }
    }

    /// Attach a help string. The last value wins.
    pub fn help(mut self, help: impl Into<String>) -> Self {
        self.help = help.into();
        self
    }

    /// Set a label. The last value for a given key wins.
    pub fn label(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.labels.insert(key.into(), value.into());
        self
    }

    /// Add a bucket. Buckets are sorted by upper bound when written, so the
    /// order in which they are added does not matter.
    pub fn bucket(mut self, upper_bound: f64, count: u64) -> Self {
        self.buckets.push(Bucket::new(upper_bound, count));
        self
    }

    /// Set the sum of all observed values.
    pub fn sum(mut self, sum: f64) -> Self {
        self.sum = sum;
        self
    }

    /// Set the total number of observations.
    pub fn count(mut self, count: u64) -> Self {
        self.count = count;
        self
    }

    /// The metric name.
    pub fn name(&self) -> &str {
        &self.name
    }
}

/// Encode a counter as a single Prometheus text exposition line group.
///
/// The output contains a `# HELP` line, a `# TYPE` line and one sample line.
/// A trailing newline is always written.
///
/// Returns an error if the metric name is not a valid Prometheus identifier.
pub fn encode_counter(counter: &Counter) -> Result<String, EncodeError> {
    let mut out = String::new();
    write_metric_header(&mut out, &counter.name, "counter", &counter.help)?;
    write_sample(&mut out, &counter.name, &counter.labels, counter.value)?;
    Ok(out)
}

/// Encode a histogram as a Prometheus text exposition block.
///
/// The output contains a `# HELP` line, a `# TYPE` line, one `_bucket` line
/// per bucket (including an `+Inf` bucket), a `_sum` line and a `_count` line.
/// A trailing newline is always written.
///
/// Returns an error if the metric name is not a valid Prometheus identifier.
pub fn encode_histogram(histogram: &Histogram) -> Result<String, EncodeError> {
    let mut out = String::new();
    write_metric_header(&mut out, &histogram.name, "histogram", &histogram.help)?;

    // Sort buckets by upper bound so the output is stable regardless of the
    // order in which the caller added them. `f64` is not `Ord`, so use
    // `partial_cmp` and fall back to `Equal` for NaN (which sorts last).
    let mut buckets = histogram.buckets.clone();
    buckets.sort_by(|a, b| {
        a.upper_bound
            .partial_cmp(&b.upper_bound)
            .unwrap_or(std::cmp::Ordering::Equal)
    });

    let bucket_name = format!("{}_bucket", histogram.name);
    let mut saw_inf = false;
    for bucket in &buckets {
        if bucket.upper_bound.is_infinite() && bucket.upper_bound.is_sign_positive() {
            saw_inf = true;
        }
        let mut labels = histogram.labels.clone();
        labels.insert("le".to_string(), format_bound(bucket.upper_bound));
        write_sample(&mut out, &bucket_name, &labels, bucket.count as f64)?;
    }

    // Prometheus expects a +Inf bucket. If the caller did not supply one, add
    // it using the declared count so the histogram is well-formed.
    if !saw_inf {
        let mut labels = histogram.labels.clone();
        labels.insert("le".to_string(), "+Inf".to_string());
        write_sample(&mut out, &bucket_name, &labels, histogram.count as f64)?;
    }

    let sum_name = format!("{}_sum", histogram.name);
    write_sample(&mut out, &sum_name, &histogram.labels, histogram.sum)?;

    let count_name = format!("{}_count", histogram.name);
    write_sample(&mut out, &count_name, &histogram.labels, histogram.count as f64)?;

    Ok(out)
}

/// Error returned when a metric name is not a valid Prometheus identifier.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EncodeError {
    name: String,
}

impl EncodeError {
    /// The offending name.
    pub fn name(&self) -> &str {
        &self.name
    }
}

impl std::fmt::Display for EncodeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "invalid metric name: {}", self.name)
    }
}

impl std::error::Error for EncodeError {}

fn write_metric_header(
    out: &mut String,
    name: &str,
    kind: &str,
    help: &str,
) -> Result<(), EncodeError> {
    if !is_valid_metric_name(name) {
        return Err(EncodeError {
            name: name.to_string(),
        });
    }
    if !help.is_empty() {
        let _ = writeln!(out, "# HELP {} {}", name, escape_help(help));
    }
    let _ = writeln!(out, "# TYPE {} {}", name, kind);
    Ok(())
}

fn write_sample(
    out: &mut String,
    name: &str,
    labels: &BTreeMap<String, String>,
    value: f64,
) -> Result<(), EncodeError> {
    if !is_valid_metric_name(name) {
        return Err(EncodeError {
            name: name.to_string(),
        });
    }
    out.push_str(name);
    write_labels(out, labels);
    out.push(' ');
    out.push_str(&format_value(value));
    out.push('\n');
    Ok(())
}

fn write_labels(out: &mut String, labels: &BTreeMap<String, String>) {
    // BTreeMap iterates in sorted key order, which is the stable ordering we
    // want. Skip labels with invalid names rather than emitting malformed
    // output; a metrics hot path should not panic on a bad label.
    let mut first = true;
    for (key, value) in labels {
        if !is_valid_label_name(key) {
            continue;
        }
        if first {
            out.push('{');
            first = false;
        } else {
            out.push(',');
        }
        out.push_str(key);
        out.push_str("=\"");
        out.push_str(&escape_label_value(value));
        out.push('"');
    }
    if !first {
        out.push('}');
    }
}

fn format_value(value: f64) -> String {
    if value.is_nan() {
        return "NaN".to_string();
    }
    if value.is_infinite() {
        return if value.is_sign_positive() {
            "+Inf".to_string()
        } else {
            "-Inf".to_string()
        };
    }
    format!("{}", value)
}

fn format_bound(bound: f64) -> String {
    if bound.is_infinite() && bound.is_sign_positive() {
        "+Inf".to_string()
    } else if bound.is_infinite() && bound.is_sign_negative() {
        "-Inf".to_string()
    } else if bound.is_nan() {
        "NaN".to_string()
    } else {
        format!("{}", bound)
    }
}

fn escape_label_value(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            other => out.push(other),
        }
    }
    out
}

fn escape_help(help: &str) -> String {
    // HELP lines use the same escaping rules as label values for backslash
    // and newline, but quotes are not special there. Escaping them anyway is
    // harmless and keeps one helper for both call sites.
    escape_label_value(help)
}

fn is_valid_metric_name(name: &str) -> bool {
    let mut chars = name.chars();
    match chars.next() {
        Some(c) if c.is_ascii_alphabetic() || c == '_' => {}
        _ => return false,
    }
    chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn is_valid_label_name(name: &str) -> bool {
    // Label names follow the same grammar as metric names, except that the
    // reserved `__` prefix is not rejected here because callers may legitimately
    // pass through internal labels.
    is_valid_metric_name(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counter_without_labels() {
        let c = Counter::new("requests_total").value(42.0);
        let got = encode_counter(&c).unwrap();
        assert_eq!(got, "# TYPE requests_total counter\nrequests_total 42\n");
    }

    #[test]
    fn counter_with_help_and_labels_sorted() {
        let c = Counter::new("requests_total")
            .help("Total requests")
            .label("method", "GET")
            .label("code", "200")
            .value(7.0);
        let got = encode_counter(&c).unwrap();
        assert_eq!(
            got,
            "# HELP requests_total Total requests\n# TYPE requests_total counter\nrequests_total{code=\"200\",method=\"GET\"} 7\n"
        );
    }

    #[test]
    fn counter_label_value_escaping() {
        let c = Counter::new("m")
            .label("path", "a\\b\"c\nd")
            .value(1.0);
        let got = encode_counter(&c).unwrap();
        assert_eq!(got, "# TYPE m counter\nm{path=\"a\\\\b\\\"c\\nd\"} 1\n");
    }

    #[test]
    fn counter_invalid_name_is_rejected() {
        let c = Counter::new("1bad");
        let err = encode_counter(&c).unwrap_err();
        assert_eq!(err.name(), "1bad");
    }

    #[test]
    fn counter_invalid_label_is_skipped() {
        let c = Counter::new("m").label("bad-label", "x").value(1.0);
        let got = encode_counter(&c).unwrap();
        assert_eq!(got, "# TYPE m counter\nm 1\n");
    }

    #[test]
    fn counter_inc_by_ignores_non_positive() {
        let mut c = Counter::new("m").value(5.0);
        c.inc_by(-1.0);
        assert_eq!(c.get_value(), 5.0);
        c.inc_by(2.0);
        assert_eq!(c.get_value(), 7.0);
    }

    #[test]
    fn histogram_with_buckets_and_sum_count() {
        let h = Histogram::new("latency_seconds")
            .help("Latency")
            .bucket(0.1, 1)
            .bucket(0.5, 3)
            .sum(0.7)
            .count(3);
        let got = encode_histogram(&h).unwrap();
        assert_eq!(
            got,
            "# HELP latency_seconds Latency\n# TYPE latency_seconds histogram\nlatency_seconds_bucket{le=\"0.1\"} 1\nlatency_seconds_bucket{le=\"0.5\"} 3\nlatency_seconds_bucket{le=\"+Inf\"} 3\nlatency_seconds_sum 0.7\nlatency_seconds_count 3\n"
        );
    }

    #[test]
    fn histogram_buckets_are_sorted() {
        let h = Histogram::new("h")
            .bucket(1.0, 1)
            .bucket(0.5, 1)
            .bucket(0.1, 1)
            .count(3);
        let got = encode_histogram(&h).unwrap();
        let bucket_lines: Vec<&str> = got
            .lines()
            .filter(|l| l.contains("_bucket"))
            .collect();
        assert_eq!(bucket_lines[0], "h_bucket{le=\"0.1\"} 1");
        assert_eq!(bucket_lines[1], "h_bucket{le=\"0.5\"} 1");
        assert_eq!(bucket_lines[2], "h_bucket{le=\"1\"} 1");
    }

    #[test]
    fn histogram_with_explicit_inf_bucket_does_not_duplicate() {
        let h = Histogram::new("h")
            .bucket(1.0, 2)
            .bucket(f64::INFINITY, 5)
            .count(5);
        let got = encode_histogram(&h).unwrap();
        let inf_count = got.matches("le=\"+Inf\"").count();
        assert_eq!(inf_count, 1);
    }

    #[test]
    fn histogram_labels_are_merged_into_buckets() {
        let h = Histogram::new("h")
            .label("route", "/")
            .bucket(1.0, 1)
            .count(1);
        let got = encode_histogram(&h).unwrap();
        assert!(got.contains("h_bucket{le=\"1\",route=\"/\"} 1"));
        assert!(got.contains("h_sum{route=\"/\"} 0"));
        assert!(got.contains("h_count{route=\"/\"} 1"));
    }

    #[test]
    fn histogram_invalid_name_is_rejected() {
        let h = Histogram::new("bad name");
        assert!(encode_histogram(&h).is_err());
    }

    #[test]
    fn format_value_handles_special_floats() {
        assert_eq!(format_value(f64::NAN), "NaN");
        assert_eq!(format_value(f64::INFINITY), "+Inf");
        assert_eq!(format_value(f64::NEG_INFINITY), "-Inf");
        assert_eq!(format_value(1.0), "1");
        assert_eq!(format_value(0.5), "0.5");
    }

    #[test]
    fn format_bound_handles_infinity() {
        assert_eq!(format_bound(f64::INFINITY), "+Inf");
        assert_eq!(format_bound(f64::NEG_INFINITY), "-Inf");
        assert_eq!(format_bound(0.25), "0.25");
    }
}
