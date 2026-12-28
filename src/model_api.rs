use crate::{
    db_err, err,
    inference::{Change, Probe, SaveError, Stored},
    require_auth, ApiResult, AppState, Principal,
};
use axum::{
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    Json,
};
use serde_json::{json, Value};

fn admin(who: &Principal) -> bool {
    who.role.eq_ignore_ascii_case("admin") || who.permissions.iter().any(|p| p == "*")
}
fn require_admin(who: &Principal) -> Result<(), (StatusCode, Json<Value>)> {
    if admin(who) {
        Ok(())
    } else {
        Err(err(
            StatusCode::FORBIDDEN,
            crate::language::t(
                "仅管理员可以修改或测试模型",
                "Only administrators can change or test models.",
            ),
        ))
    }
}

pub async fn get(State(st): State<AppState>, headers: HeaderMap) -> ApiResult<Value> {
    let who = require_auth(&st, &headers).await?;
    let stored = Stored::read(&st.db).await.map_err(db_err)?;
    Ok(Json(st.catalog.describe(&stored, admin(&who))))
}

pub async fn save(
    State(st): State<AppState>,
    headers: HeaderMap,
    Json(change): Json<Change>,
) -> ApiResult<Value> {
    let who = require_auth(&st, &headers).await?;
    require_admin(&who)?;
    let saved = st
        .catalog
        .save(&st.db, &who.email, change)
        .await
        .map_err(|e| match e {
            SaveError::Conflict => err(
                StatusCode::CONFLICT,
                crate::language::t(
                    "其他管理员刚更新了设置，请重新加载后再编辑",
                    "Settings changed. Reload before editing.",
                ),
            ),
            SaveError::Invalid(message) => err(StatusCode::UNPROCESSABLE_ENTITY, message),
            SaveError::Database(e) => db_err(e),
        })?;
    Ok(Json(st.catalog.describe(&saved, true)))
}

pub async fn list(
    State(st): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Query(q): Query<std::collections::HashMap<String, String>>,
) -> ApiResult<Value> {
    let who = require_auth(&st, &headers).await?;
    require_admin(&who)?;
    let items = st
        .catalog
        .models(&id, q.get("protocol").map(String::as_str).unwrap_or("auto"))
        .await
        .map_err(|_| {
            err(
                StatusCode::BAD_GATEWAY,
                crate::language::t(
                    "服务未提供模型列表，可手动填写模型 ID",
                    "Catalog unavailable. Enter the model ID manually.",
                ),
            )
        })?;
    Ok(Json(json!({"items":items})))
}

pub async fn test(
    State(st): State<AppState>,
    headers: HeaderMap,
    Json(probe): Json<Probe>,
) -> ApiResult<Value> {
    let who = require_auth(&st, &headers).await?;
    require_admin(&who)?;
    let roles = st
        .catalog
        .resolve(&[(probe.role, probe.choice)].into())
        .map_err(|e| err(StatusCode::UNPROCESSABLE_ENTITY, e.to_string()))?;
    let mut context = crate::activity::Activity::new(&st.db, &st.catalog, 0, None, 0)
        .await
        .map_err(crate::db_err)?;
    context.purpose = "test";
    let gateway = st.models.a100.configured(roles);
    let result = tokio::time::timeout(
        std::time::Duration::from_secs(35),
        crate::activity::CURRENT.scope(context, gateway.check_model(probe.role)),
    )
    .await;
    let out = match result {
        Ok(Ok(value)) => value,
        Ok(Err(_)) => json!({"ok":false,"reason":"invalid_response"}),
        Err(_) => json!({"ok":false,"reason":"timeout"}),
    };
    st.db
        .add_audit(
            &who.email,
            "models.test",
            "inference",
            json!({"role":probe.role,"ok":out["ok"]}),
        )
        .await;
    Ok(Json(out))
}
