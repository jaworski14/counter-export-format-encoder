# counter-export-format-encoder

Serializes counter and histogram snapshots into the Prometheus text exposition
format using only the Rust standard library.

## Usage

```rust
use counter_export_format_encoder::{encode_counter, encode_histogram, Counter, Histogram};

let counter = Counter::new("requests_total")
    .help("Total requests")
    .label("method", "GET")
    .value(42.0);

let text = encode_counter(&counter).unwrap();
assert_eq!(
    text,
    "# HELP requests_total Total requests\n# TYPE requests_total counter\nrequests_total{method=\"GET\"} 42\n"
);

let histogram = Histogram::new("latency_seconds")
    .bucket(0.1, 1)
    .bucket(0.5, 3)
    .sum(0.7)
    .count(3);

let text = encode_histogram(&histogram).unwrap();
assert!(text.contains("latency_seconds_bucket{le=\"+Inf\"} 3"));
```

`encode_counter` and `encode_histogram` return `Result<String, EncodeError>`.
`EncodeError::name` returns the offending metric name.

## Why this exists

Metrics exporters frequently pull in a full Prometheus client library just to
format a handful of samples. That library is large, versioned on its own
schedule, and often carries a transitive dependency tree far bigger than the
formatting logic itself. This crate implements only the text exposition
format, with no dependencies, so it can be dropped into a binary that already
knows how to collect its own metrics.

The trade-off is that this crate does not implement the OpenMetrics format,
exemplars, native histograms, or a registry. It formats what you hand it and
nothing more. If you need those features, use a full client library.

## The awkward edge

Label ordering and histogram bucket ordering are not preserved from the order
you supply them. Labels are emitted in lexicographic order by name, and
histogram buckets are sorted by upper bound. This is deliberate: it makes the
output deterministic and diffable. If you were relying on a particular
insertion order appearing in the output, you will be surprised.

A second edge: if you do not supply an `+Inf` bucket to a histogram, one is
synthesized using the declared count. If you supply one explicitly, it is used
and not duplicated. The declared count is also used for the `_count` line
regardless of the bucket counts, so the caller is responsible for keeping the
bucket counts and the total count consistent.

A third edge: label names that are not valid Prometheus identifiers are
silently skipped rather than causing an error. Metric names, by contrast, are
validated and cause `EncodeError`. The asymmetry is intentional: a bad metric
name means the whole sample is unusable, while a bad label means one label is
dropped and the sample is still useful.
