//! The live layer routes (record D41): shapes that a program, such as an AI agent, draws in the
//! scene while the twin runs. A change reaches every viewer and the snapshots.
//!
//! - `GET /v1/layers:schema`: JSON Schema of a shape, for the program that writes them.
//! - `GET /v1/layers`: ids and shape counts.
//! - `GET /v1/layers/{id}`, `PUT`: `{"shapes": [...]}`, all shapes of a layer.
//! - `PATCH /v1/layers/{id}`: `{"set": [...], "remove": [ids]}`; other shapes stay.
//! - `DELETE /v1/layers/{id}`.
//!
//! The same changes can come over the stream as `ClientMsg::Layer`, which suits shapes that move.
//! A click on a shape comes back as the event `dt.layer.click`.

use crate::model_api::ApiError;
use crate::server::Hub;
use axum::Json;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use dt_data::{LayerChange, Shape};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::Value;

/// Largest request body.
pub(crate) const MAX_BODY: usize = 8 << 20;

type Reply = Result<Json<Value>, ApiError>;

/// `PUT` body. Shapes stay JSON values at first, so that an error can name the one it is about.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Content {
    shapes: Vec<Value>,
}

/// `PATCH` body.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Patch {
    #[serde(default)]
    set: Vec<Value>,
    #[serde(default)]
    remove: Vec<String>,
}

fn parse<T: DeserializeOwned>(body: &[u8]) -> Result<T, ApiError> {
    serde_json::from_slice(body).map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, "BAD_JSON", e.to_string()))
}

fn refused(message: String) -> ApiError {
    ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "BAD_LAYER", message)
}

/// Reads the shapes and applies the change, off the async workers as both can take a while.
async fn change(hub: Hub, layer: String, replace: bool, shapes: Vec<Value>, remove: Vec<String>) -> Reply {
    let work = move || {
        let set = shapes.into_iter().map(Shape::from_value).collect::<Result<_, _>>()?;
        let change = LayerChange {
            layer: layer.clone(),
            replace,
            set,
            remove,
        };
        let shapes = hub.change_layer(change)?;
        Ok(serde_json::json!({ "id": layer, "shapes": shapes }))
    };
    match tokio::task::spawn_blocking(work).await {
        Ok(r) => r.map(Json).map_err(refused),
        Err(e) => Err(ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL",
            e.to_string(),
        )),
    }
}

pub(crate) async fn schema() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "application/schema+json")],
        dt_data::SHAPE_SCHEMA,
    )
}

pub(crate) async fn list(State(hub): State<Hub>) -> Json<Value> {
    let layers = hub.layers.lock().expect("layer lock");
    let list = layers.list();
    let list: Vec<Value> = list
        .map(|(id, n)| serde_json::json!({ "id": id, "shapes": n }))
        .collect();
    Json(serde_json::json!({ "layers": list }))
}

pub(crate) async fn read(State(hub): State<Hub>, Path(id): Path<String>) -> Result<Response, ApiError> {
    // Written without a `Value` in between, which would turn 0.4 into 0.4000000059604645.
    #[derive(serde::Serialize)]
    struct Content<'a> {
        shapes: Vec<&'a Shape>,
    }
    let shapes = hub.layers.lock().expect("layer lock").shared(&id);
    match &shapes {
        Some(shapes) => Ok(Json(Content {
            shapes: shapes.iter().map(|s| &**s).collect(),
        })
        .into_response()),
        None => Err(ApiError::new(
            StatusCode::NOT_FOUND,
            "NOT_FOUND",
            format!("no layer {id:?}"),
        )),
    }
}

pub(crate) async fn put(State(hub): State<Hub>, Path(id): Path<String>, body: Bytes) -> Reply {
    let c: Content = parse(&body)?;
    change(hub, id, true, c.shapes, Vec::new()).await
}

pub(crate) async fn patch(State(hub): State<Hub>, Path(id): Path<String>, body: Bytes) -> Reply {
    let p: Patch = parse(&body)?;
    change(hub, id, false, p.set, p.remove).await
}

pub(crate) async fn delete(State(hub): State<Hub>, Path(id): Path<String>) -> Result<StatusCode, ApiError> {
    let done = change(hub, id, true, Vec::new(), Vec::new()).await;
    done.map(|_| StatusCode::NO_CONTENT)
}
