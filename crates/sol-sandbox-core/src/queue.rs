//! Redis Streams queue operations

use crate::{
    error::{Error, Result},
    models::{BuildRequest, JobState, JobStatus},
    redis_keys::{self, CONSUMER_GROUP, STREAM_KEY},
};
use redis::{aio::ConnectionManager, AsyncCommands, RedisResult, Value};
use tracing::{debug, info};
use uuid::Uuid;

/// Job payload extracted from stream message
#[derive(Debug, Clone)]
pub struct JobPayload {
    pub uuid: Uuid,
    pub stream_id: String,
    pub files_json: String,
    pub flags_json: String,
}

/// Ensure the consumer group exists for the build jobs stream
pub async fn ensure_consumer_group(conn: &ConnectionManager) -> Result<()> {
    let mut conn = conn.clone();

    // Try to create the group; ignore error if it already exists
    let result: RedisResult<()> = redis::cmd("XGROUP")
        .arg("CREATE")
        .arg(STREAM_KEY)
        .arg(CONSUMER_GROUP)
        .arg("0")
        .arg("MKSTREAM")
        .query_async(&mut conn)
        .await;

    match result {
        Ok(_) => {
            info!(
                "Created consumer group '{}' on stream '{}'",
                CONSUMER_GROUP, STREAM_KEY
            );
        }
        Err(e) => {
            // BUSYGROUP means group already exists, which is fine
            if !e.to_string().contains("BUSYGROUP") {
                return Err(Error::Redis(e));
            }
            debug!("Consumer group '{}' already exists", CONSUMER_GROUP);
        }
    }

    Ok(())
}

/// Check if a job already exists (for idempotency)
pub async fn job_exists(conn: &mut ConnectionManager, uuid: Uuid) -> Result<bool> {
    let key = redis_keys::job_key(uuid);
    let exists: bool = conn.exists(&key).await?;
    Ok(exists)
}

/// Enqueue a new build job
pub async fn enqueue_build_job(
    conn: &mut ConnectionManager,
    uuid: Uuid,
    request: &BuildRequest,
    ttl_secs: u64,
) -> Result<()> {
    let job_key = redis_keys::job_key(uuid);
    let logs_key = redis_keys::job_logs_key(uuid);

    // Serialize files and flags
    let files_json = serde_json::to_string(&request.files)?;
    let flags_json = serde_json::to_string(&request.flags)?;

    // Create job status hash
    let now = chrono::Utc::now().to_rfc3339();
    let _: () = redis::pipe()
        .hset(&job_key, "state", JobState::Queued.to_string())
        .hset(&job_key, "progress", 0)
        .hset(&job_key, "created_at", &now)
        .hset(&job_key, "files_json", &files_json)
        .hset(&job_key, "flags_json", &flags_json)
        .expire(&job_key, ttl_secs as i64)
        .query_async(conn)
        .await?;

    // Initialize empty logs list with TTL
    let _: () = redis::pipe()
        .rpush(&logs_key, format!("[{}] Job queued", now))
        .expire(&logs_key, ttl_secs as i64)
        .query_async(conn)
        .await?;

    // Add to stream
    let _: () = redis::cmd("XADD")
        .arg(STREAM_KEY)
        .arg("*")
        .arg("uuid")
        .arg(uuid.to_string())
        .arg("files_json")
        .arg(&files_json)
        .arg("flags_json")
        .arg(&flags_json)
        .query_async(conn)
        .await?;

    debug!("Enqueued job {} to stream", uuid);
    Ok(())
}

/// Claim a job from the stream using XREADGROUP
pub async fn claim_job(
    conn: &mut ConnectionManager,
    consumer_name: &str,
    block_ms: u64,
) -> Result<Option<JobPayload>> {
    // XREADGROUP GROUP sol-sandbox <consumer> BLOCK <ms> COUNT 1 STREAMS sol-sandbox:build_jobs >
    let result: Value = redis::cmd("XREADGROUP")
        .arg("GROUP")
        .arg(CONSUMER_GROUP)
        .arg(consumer_name)
        .arg("BLOCK")
        .arg(block_ms)
        .arg("COUNT")
        .arg(1)
        .arg("STREAMS")
        .arg(STREAM_KEY)
        .arg(">")
        .query_async(conn)
        .await?;

    // Parse the response
    // Format: [[stream_name, [[id, [field, value, field, value, ...]]]]]
    let streams = match result {
        Value::Bulk(streams) if !streams.is_empty() => streams,
        Value::Nil => return Ok(None),
        _ => return Ok(None),
    };

    let stream_data = match &streams[0] {
        Value::Bulk(data) if data.len() >= 2 => data,
        _ => return Ok(None),
    };

    let messages = match &stream_data[1] {
        Value::Bulk(msgs) if !msgs.is_empty() => msgs,
        _ => return Ok(None),
    };

    let message = match &messages[0] {
        Value::Bulk(msg) if msg.len() >= 2 => msg,
        _ => return Ok(None),
    };

    // Extract stream ID
    let stream_id = match &message[0] {
        Value::Data(id) => String::from_utf8_lossy(id).to_string(),
        _ => return Ok(None),
    };

    // Extract fields
    let fields = match &message[1] {
        Value::Bulk(f) => f,
        _ => return Ok(None),
    };

    let mut uuid_str = None;
    let mut files_json = None;
    let mut flags_json = None;

    let mut i = 0;
    while i < fields.len() - 1 {
        let key = match &fields[i] {
            Value::Data(k) => String::from_utf8_lossy(k).to_string(),
            _ => {
                i += 2;
                continue;
            }
        };
        let value = match &fields[i + 1] {
            Value::Data(v) => String::from_utf8_lossy(v).to_string(),
            _ => {
                i += 2;
                continue;
            }
        };

        match key.as_str() {
            "uuid" => uuid_str = Some(value),
            "files_json" => files_json = Some(value),
            "flags_json" => flags_json = Some(value),
            _ => {}
        }
        i += 2;
    }

    let uuid = match uuid_str {
        Some(s) => Uuid::parse_str(&s)
            .map_err(|_| Error::Validation("Invalid UUID in stream".to_string()))?,
        None => return Ok(None),
    };

    Ok(Some(JobPayload {
        uuid,
        stream_id,
        files_json: files_json.unwrap_or_default(),
        flags_json: flags_json.unwrap_or_else(|| "{}".to_string()),
    }))
}

/// Acknowledge a processed message
pub async fn ack_job(conn: &mut ConnectionManager, stream_id: &str) -> Result<()> {
    let _: () = redis::cmd("XACK")
        .arg(STREAM_KEY)
        .arg(CONSUMER_GROUP)
        .arg(stream_id)
        .query_async(conn)
        .await?;
    Ok(())
}

/// Update job state and progress
pub async fn update_job_state(
    conn: &mut ConnectionManager,
    uuid: Uuid,
    state: JobState,
    progress: u8,
) -> Result<()> {
    let key = redis_keys::job_key(uuid);
    let _: () = redis::pipe()
        .hset(&key, "state", state.to_string())
        .hset(&key, "progress", progress)
        .query_async(conn)
        .await?;
    Ok(())
}

/// Set job started timestamp
pub async fn set_job_started(conn: &mut ConnectionManager, uuid: Uuid) -> Result<()> {
    let key = redis_keys::job_key(uuid);
    let now = chrono::Utc::now().to_rfc3339();
    let _: () = conn.hset(&key, "started_at", &now).await?;
    Ok(())
}

/// Set job finished timestamp
pub async fn set_job_finished(conn: &mut ConnectionManager, uuid: Uuid) -> Result<()> {
    let key = redis_keys::job_key(uuid);
    let now = chrono::Utc::now().to_rfc3339();
    let _: () = conn.hset(&key, "finished_at", &now).await?;
    Ok(())
}

/// Set job error message
pub async fn set_job_error(conn: &mut ConnectionManager, uuid: Uuid, error: &str) -> Result<()> {
    let key = redis_keys::job_key(uuid);
    let _: () = conn.hset(&key, "error", error).await?;
    Ok(())
}

/// Set job result JSON
pub async fn set_job_result(
    conn: &mut ConnectionManager,
    uuid: Uuid,
    result_json: &str,
) -> Result<()> {
    let key = redis_keys::job_key(uuid);
    let _: () = conn.hset(&key, "result_json", result_json).await?;
    Ok(())
}

/// Append a log line to the job's log list
pub async fn append_log(conn: &mut ConnectionManager, uuid: Uuid, line: &str) -> Result<()> {
    let key = redis_keys::job_logs_key(uuid);
    let _: () = conn.rpush(&key, line).await?;

    // Trim to keep only last 2500 entries (with some buffer over 2000)
    let _: () = conn.ltrim(&key, -2500, -1).await?;
    Ok(())
}

/// Get job status from Redis hash
pub async fn get_job_status(conn: &mut ConnectionManager, uuid: Uuid) -> Result<Option<JobStatus>> {
    let key = redis_keys::job_key(uuid);

    let result: Vec<(String, String)> = conn.hgetall(&key).await?;
    if result.is_empty() {
        return Ok(None);
    }

    let mut state = JobState::Queued;
    let mut progress = 0u8;
    let mut created_at = None;
    let mut started_at = None;
    let mut finished_at = None;
    let mut error = None;
    let mut result_json = None;

    for (field, value) in result {
        match field.as_str() {
            "state" => state = value.parse().unwrap_or(JobState::Queued),
            "progress" => progress = value.parse().unwrap_or(0),
            "created_at" => created_at = Some(value),
            "started_at" => started_at = if value.is_empty() { None } else { Some(value) },
            "finished_at" => finished_at = if value.is_empty() { None } else { Some(value) },
            "error" => error = if value.is_empty() { None } else { Some(value) },
            "result_json" => result_json = if value.is_empty() { None } else { Some(value) },
            _ => {}
        }
    }

    Ok(Some(JobStatus {
        state,
        progress,
        created_at,
        started_at,
        finished_at,
        error,
        result_json,
    }))
}

/// Get job logs (last N lines)
pub async fn get_job_logs(
    conn: &mut ConnectionManager,
    uuid: Uuid,
    limit: isize,
) -> Result<Vec<String>> {
    let key = redis_keys::job_logs_key(uuid);
    let logs: Vec<String> = conn.lrange(&key, -limit, -1).await?;
    Ok(logs)
}

/// Store a binary artifact (e.g., .so file) for a job
pub async fn store_artifact(
    conn: &mut ConnectionManager,
    uuid: Uuid,
    name: &str,
    data: &[u8],
    ttl_secs: u64,
) -> Result<()> {
    let key = redis_keys::job_artifact_key(uuid, name);

    // Store as raw bytes (Redis handles binary data)
    let _: () = conn.set_ex(&key, data, ttl_secs).await?;

    info!(
        "Stored artifact '{}' for job {} ({} bytes, TTL {}s)",
        name,
        uuid,
        data.len(),
        ttl_secs
    );
    Ok(())
}

/// Get a binary artifact for a job
pub async fn get_artifact(
    conn: &mut ConnectionManager,
    uuid: Uuid,
    name: &str,
) -> Result<Option<Vec<u8>>> {
    let key = redis_keys::job_artifact_key(uuid, name);
    let data: Option<Vec<u8>> = conn.get(&key).await?;
    Ok(data)
}
