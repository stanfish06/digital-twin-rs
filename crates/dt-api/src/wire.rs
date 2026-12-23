use arrow_array::{Array, Float64Array, Int64Array, RecordBatch, UInt8Array, UInt32Array};
use arrow_schema::{DataType, Field, Schema};
use dt_data::{Document, Event, LayerChange, Quality, Sample};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

/// First byte of a binary frame that carries a signal batch.
pub const BATCH_OPCODE: u8 = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    /// Renders the scene: receives the document and signals, sends UI events.
    Viewer,
    /// Writes signals.
    Producer,
    /// Receives events (and signals, if it subscribes).
    Monitor,
}

/// A sample written by path, for clients that do not track signal ids.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WriteSample {
    pub path: String,
    pub value: f64,
    /// Nanoseconds since the Unix epoch; the server's receive time when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time_ns: Option<i64>,
    /// `Quality` as a number; good when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quality: Option<u8>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientMsg {
    /// First frame on a connection.
    Hello {
        role: Role,
        /// Signal path filter: `*`, a prefix ending in `*`, or an exact path. None for no signals.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        signals: Option<String>,
        /// Event type patterns to receive, e.g. `["dt.part.*"]`.
        #[serde(default)]
        events: Vec<String>,
        /// Maximum signal batch rate; the server conflates to it.
        #[serde(default = "default_rate")]
        max_rate_hz: f32,
    },
    Write {
        samples: Vec<WriteSample>,
    },
    Event {
        event: Event,
    },
    /// Draws, changes or removes shapes of a live layer (record D41). The server answers a change it
    /// refuses with `ServerMsg::Error`.
    Layer {
        change: LayerChange,
    },
}

fn default_rate() -> f32 {
    30.0
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerMsg {
    /// Catalog additions: (id, path) pairs. Batch frames refer to these ids.
    Catalog {
        signals: Vec<(u32, String)>,
    },
    /// The current document (bindings, panels, rules); replaces any earlier one.
    Document {
        document: Box<Document>,
    },
    /// What changed in the live layers since the last such frame; all of them in the first one.
    Layers {
        changes: Vec<LayerChange>,
    },
    Event {
        event: Event,
    },
    Error {
        message: String,
    },
}

fn schema() -> Arc<Schema> {
    Arc::new(Schema::new(vec![
        Field::new("signal_id", DataType::UInt32, false),
        Field::new("time_ns", DataType::Int64, false),
        Field::new("quality", DataType::UInt8, false),
        Field::new("value", DataType::Float64, false),
    ]))
}

/// A binary frame: opcode, u32 stream id (0), then one Arrow IPC stream (schema and one batch).
pub fn encode_batch(samples: &[Sample]) -> Vec<u8> {
    let batch = RecordBatch::try_new(
        schema(),
        vec![
            Arc::new(UInt32Array::from_iter_values(samples.iter().map(|s| s.id))),
            Arc::new(Int64Array::from_iter_values(samples.iter().map(|s| s.time_ns))),
            Arc::new(UInt8Array::from_iter_values(samples.iter().map(|s| s.quality as u8))),
            Arc::new(Float64Array::from_iter_values(samples.iter().map(|s| s.value))),
        ],
    )
    .expect("columns match the schema");
    let mut out = vec![BATCH_OPCODE, 0, 0, 0, 0];
    {
        let mut w = arrow_ipc::writer::StreamWriter::try_new(&mut out, &batch.schema()).expect("in-memory writer");
        w.write(&batch).expect("in-memory write");
        w.finish().expect("in-memory finish");
    }
    out
}

/// Decodes a frame written by `encode_batch` (or any Arrow IPC stream with those columns).
pub fn decode_batch(frame: &[u8]) -> Result<Vec<Sample>, String> {
    if frame.len() < 5 || frame[0] != BATCH_OPCODE {
        return Err("not a signal batch frame".into());
    }
    let reader = arrow_ipc::reader::StreamReader::try_new(&frame[5..], None).map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    for batch in reader {
        let b = batch.map_err(|e| e.to_string())?;
        let col = |name: &str| {
            b.column_by_name(name)
                .ok_or_else(|| format!("batch has no column {name}"))
        };
        let ids = col("signal_id")?
            .as_any()
            .downcast_ref::<UInt32Array>()
            .ok_or("signal_id is not u32")?;
        let times = col("time_ns")?
            .as_any()
            .downcast_ref::<Int64Array>()
            .ok_or("time_ns is not i64")?;
        let quality = col("quality")?
            .as_any()
            .downcast_ref::<UInt8Array>()
            .ok_or("quality is not u8")?;
        let values = col("value")?
            .as_any()
            .downcast_ref::<Float64Array>()
            .ok_or("value is not f64")?;
        for i in 0..ids.len() {
            out.push(Sample {
                id: ids.value(i),
                time_ns: times.value(i),
                quality: Quality::from_u8(quality.value(i)),
                value: values.value(i),
            });
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn batches_round_trip_through_arrow_ipc() {
        let s = vec![
            Sample {
                id: 3,
                time_ns: 1_700_000_000_000_000_000,
                quality: Quality::Good,
                value: 61.5,
            },
            Sample {
                id: 0,
                time_ns: -5,
                quality: Quality::Stale,
                value: f64::NAN,
            },
        ];
        let d = decode_batch(&encode_batch(&s)).unwrap();
        assert_eq!(d.len(), 2);
        assert_eq!(d[0], s[0]);
        assert_eq!((d[1].id, d[1].time_ns, d[1].quality), (0, -5, Quality::Stale));
        assert!(d[1].value.is_nan());
        assert!(decode_batch(&[9, 0, 0, 0, 0]).is_err());
    }

    #[test]
    fn control_frames_use_a_type_tag() {
        let m: ClientMsg = serde_json::from_str(r#"{"type": "hello", "role": "monitor", "events": ["dt.*"]}"#).unwrap();
        assert_eq!(
            m,
            ClientMsg::Hello {
                role: Role::Monitor,
                signals: None,
                events: vec!["dt.*".into()],
                max_rate_hz: 30.0
            }
        );
        let w = serde_json::to_value(ServerMsg::Catalog {
            signals: vec![(0, "a/b".into())],
        })
        .unwrap();
        assert_eq!(w, serde_json::json!({"type": "catalog", "signals": [[0, "a/b"]]}));
    }
}
