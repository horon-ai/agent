//! Metrics: totals and distributions over every session of this process.
//!
//! They are added up here, so a request is as large as the number of tools and
//! models in use and not as the work done. No session is named, since each one
//! would be a series of its own that the backend keeps forever.

use std::time::SystemTime;

use serde_json::{Value, json};

use super::export::{Attributes, Batch, Signal, attributes, nanos, setting};

/// The bounds the conventions give for one call and for a whole turn, in seconds.
const CALL: &[f64] = &[0.01, 0.025, 0.05, 0.1, 0.25, 0.5, 1.0, 2.5, 5.0, 10.0, 30.0, 60.0];
const TURN: &[f64] = &[
    0.1, 0.25, 0.5, 1.0, 2.5, 5.0, 10.0, 30.0, 60.0, 120.0, 300.0, 600.0, 1800.0, 3600.0, 7200.0, 21600.0, 43200.0,
    86400.0,
];
/// Series one process may have, OpenTelemetry's own default. Measurements of more
/// share one, so names nobody foresaw cannot grow this without end.
const SERIES: usize = 2000;

#[derive(Debug)]
pub(super) struct Instrument {
    name: &'static str,
    unit: &'static str,
    /// The bounds of a distribution; none for a total.
    bounds: &'static [f64],
}

const fn total(name: &'static str, unit: &'static str) -> Instrument {
    Instrument {
        name,
        unit,
        bounds: &[],
    }
}

const fn seconds(name: &'static str, bounds: &'static [f64]) -> Instrument {
    Instrument {
        name,
        unit: "s",
        bounds,
    }
}

pub(super) static TURN_TIME: Instrument = seconds("gen_ai.invoke_agent.duration", TURN);
pub(super) static MODEL_TIME: Instrument = seconds("gen_ai.client.inference.duration", CALL);
pub(super) static TOOL_TIME: Instrument = seconds("gen_ai.execute_tool.duration", CALL);
pub(super) static INPUT: Instrument = total("gen_ai.client.inference.usage.input_tokens", "{token}");
pub(super) static OUTPUT: Instrument = total("gen_ai.client.inference.usage.output_tokens", "{token}");
pub(super) static CACHE_READ: Instrument = total("gen_ai.client.inference.usage.cache_read.input_tokens", "{token}");
pub(super) static CACHE_WRITE: Instrument = total("gen_ai.client.inference.usage.cache_write.input_tokens", "{token}");
pub(super) static COST: Instrument = total("horon.cost.usage", "USD");
pub(super) static SESSIONS: Instrument = total("horon.session.count", "{session}");
pub(super) static LINES: Instrument = total("horon.lines_of_code.count", "{line}");

#[derive(Debug)]
pub(super) struct Measurement {
    pub instrument: &'static Instrument,
    pub value: f64,
    pub attributes: Attributes,
}

struct Series {
    instrument: &'static Instrument,
    attributes: Attributes,
    count: u64,
    sum: f64,
    min: f64,
    max: f64,
    /// How many fell between two bounds, with one more for those above the last.
    buckets: Vec<u64>,
}

pub(super) struct Metrics {
    series: Vec<Series>,
    since: SystemTime,
    waiting: usize,
    /// Whether a request says what was added since the last one instead of the
    /// totals of the process.
    delta: bool,
}

impl Metrics {
    pub(super) fn from_env(var: &impl Fn(&str) -> Option<String>) -> Self {
        let preference = setting(var, "OTEL_EXPORTER_OTLP_METRICS_TEMPORALITY_PREFERENCE");
        Self {
            series: Vec::new(),
            since: SystemTime::now(),
            waiting: 0,
            delta: preference.is_some_and(|chosen| !chosen.eq_ignore_ascii_case("cumulative")),
        }
    }

    fn series(&mut self, instrument: &'static Instrument, attributes: Attributes) -> &mut Series {
        let place = |series: &[Series], attributes: &Attributes| {
            series
                .iter()
                .position(|series| series.instrument.name == instrument.name && series.attributes == *attributes)
        };
        let (found, attributes) = match place(&self.series, &attributes) {
            None if self.series.len() >= SERIES => {
                let rest = vec![("otel.metric.overflow", json!(true))];
                (place(&self.series, &rest), rest)
            }
            found => (found, attributes),
        };
        let at = found.unwrap_or_else(|| {
            self.series.push(Series {
                instrument,
                attributes,
                count: 0,
                sum: 0.0,
                min: f64::INFINITY,
                max: f64::NEG_INFINITY,
                buckets: vec![0; instrument.bounds.len() + 1],
            });
            self.series.len() - 1
        });
        &mut self.series[at]
    }
}

impl Batch for Metrics {
    type Item = Measurement;
    const SIGNAL: Signal = Signal {
        variable: "METRICS",
        path: "v1/metrics",
        levels: ["resourceMetrics", "scopeMetrics", "metrics"],
        items: "metrics",
        // They only add up, so there is never a reason to hurry.
        full: usize::MAX,
        interval: ("OTEL_METRIC_EXPORT_INTERVAL", 60_000),
    };

    fn add(&mut self, measurement: Measurement) {
        self.waiting += 1;
        let Measurement {
            instrument,
            value,
            attributes,
        } = measurement;
        let series = self.series(instrument, attributes);
        series.count += 1;
        series.sum += value;
        series.min = series.min.min(value);
        series.max = series.max.max(value);
        // A value on a bound belongs below it.
        let bucket = instrument.bounds.partition_point(|bound| *bound < value);
        series.buckets[bucket] += 1;
    }

    fn waiting(&self) -> usize {
        self.waiting
    }

    fn take(&mut self) -> Vec<Value> {
        // Numbers of `AggregationTemporality`.
        let temporality = if self.delta { 1 } else { 2 };
        let now = SystemTime::now();
        let (since, until) = (nanos(self.since), nanos(now));
        let mut metrics: Vec<(&'static Instrument, Vec<Value>)> = Vec::new();
        for series in &self.series {
            let mut point = series.point();
            point["startTimeUnixNano"] = json!(since);
            point["timeUnixNano"] = json!(until);
            match metrics
                .iter_mut()
                .find(|(instrument, _)| instrument.name == series.instrument.name)
            {
                Some((_, points)) => points.push(point),
                None => metrics.push((series.instrument, vec![point])),
            }
        }
        self.waiting = 0;
        if self.delta {
            self.series.clear();
            self.since = now;
        }
        let metric = |(instrument, points): (&Instrument, Vec<Value>)| {
            let mut data = json!({"aggregationTemporality": temporality, "dataPoints": points});
            let kind = if instrument.bounds.is_empty() {
                data["isMonotonic"] = json!(true);
                "sum"
            } else {
                "histogram"
            };
            json!({"name": instrument.name, "unit": instrument.unit, kind: data})
        };
        metrics.into_iter().map(metric).collect()
    }
}

impl Series {
    fn point(&self) -> Value {
        let attributes = attributes(&self.attributes);
        // 64-bit whole numbers are strings in the JSON form.
        if !self.instrument.bounds.is_empty() {
            let buckets = self.buckets.iter().map(u64::to_string);
            return json!({
                "attributes": attributes,
                "count": self.count.to_string(),
                "sum": self.sum,
                "min": self.min,
                "max": self.max,
                "bucketCounts": buckets.collect::<Vec<_>>(),
                "explicitBounds": self.instrument.bounds,
            });
        }
        // Money has fractions, everything else that is added up is counted.
        if self.instrument.unit == "USD" {
            json!({"attributes": attributes, "asDouble": self.sum})
        } else {
            json!({"attributes": attributes, "asInt": format!("{:.0}", self.sum)})
        }
    }
}
