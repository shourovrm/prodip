//! `generate_video`: starts a job at `POST /videos`, polls `GET /videos/{id}`
//! and downloads the finished file. A video takes minutes and the job goes
//! on, and is paid for, even when Prodip stops, so each job is written to
//! `videos/pending-jobs.json` when it starts; a later call with `job_id`
//! collects it at no new cost.

use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{
    copy_present, error_message, file_stem, into_output, required_prompt, save, saved_text,
    spend_request,
};
use crate::openrouter::Client;
use crate::tool::{BoxFuture, Request, Tool, ToolContext, ToolOutput};
use crate::{Context, Error, Result};

/// The call hands over before the agent loop's own limit would stop it.
const HAND_OVER_AFTER: Duration = Duration::from_secs(7 * 60 + 30);
/// Most short videos finish within a minute or two, so the first minute is
/// polled more often.
const FAST_POLLING_FOR: Duration = Duration::from_mins(1);
const FAST_POLL: Duration = Duration::from_secs(10);
const SLOW_POLL: Duration = Duration::from_secs(20);

pub(super) struct GenerateVideo {
    model: String,
    client: Client,
}

/// One line of `pending-jobs.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct PendingJob {
    job_id: String,
    model: String,
    file_stem: String,
}

impl GenerateVideo {
    pub(super) fn new(model: String, client: Client) -> Self {
        Self { model, client }
    }

    async fn generate(&self, arguments: &Value, context: &ToolContext) -> Result<String> {
        let videos_dir = context.session_dir.join("videos");
        if let Some(job_id) = arguments["job_id"].as_str() {
            check_job_id(job_id)?;
            let job = find_pending(&videos_dir, job_id)?.unwrap_or_else(|| PendingJob {
                job_id: job_id.to_string(),
                model: self.model.clone(),
                file_stem: file_stem(arguments, "video"),
            });
            return self.wait_for(&job, &videos_dir).await;
        }
        let mut body = json!({"model": self.model, "prompt": required_prompt(arguments)?});
        copy_present(
            arguments,
            &mut body,
            &["duration", "resolution", "aspect_ratio", "generate_audio"],
        );
        let answer = self.client.post_json("/videos", &body).await?;
        let Some(job_id) = answer["id"].as_str().filter(|id| !id.is_empty()) else {
            let said =
                error_message(&answer).unwrap_or_else(|| "the answer had no job id".to_string());
            return Err(Error::new(said));
        };
        check_job_id(job_id)?;
        let job = PendingJob {
            job_id: job_id.to_string(),
            model: self.model.clone(),
            file_stem: file_stem(arguments, "video"),
        };
        add_pending(&videos_dir, &job)?;
        self.wait_for(&job, &videos_dir).await
    }

    async fn wait_for(&self, job: &PendingJob, videos_dir: &Path) -> Result<String> {
        let started = Instant::now();
        loop {
            let status = self
                .client
                .get_json(&format!("/videos/{}", job.job_id))
                .await?;
            let word = status["status"].as_str().unwrap_or_default().to_lowercase();
            match word.as_str() {
                "completed" => return self.collect(job, &status, videos_dir).await,
                "failed" | "cancelled" | "canceled" | "expired" => {
                    remove_pending(videos_dir, &job.job_id)?;
                    let reason =
                        error_message(&status).unwrap_or_else(|| "no reason given".to_string());
                    return Err(Error::new(format!(
                        "the video job {} ended as {word}: {reason}",
                        job.job_id
                    )));
                }
                // Any other word, such as "pending" or "in_progress", means
                // still working; the hand-over time ends the wait.
                _ => {}
            }
            let Some(delay) = poll_delay(started.elapsed()) else {
                return Ok(still_running_text(job));
            };
            tokio::time::sleep(delay).await;
        }
    }

    async fn collect(&self, job: &PendingJob, status: &Value, videos_dir: &Path) -> Result<String> {
        let url = status["unsigned_urls"][0]
            .as_str()
            .context("the job is done but lists no video file")?;
        if !url.starts_with("http://") && !url.starts_with("https://") {
            return Err(Error::new(format!(
                "the video link is not a full address: {url}"
            )));
        }
        let bytes = self.client.get_bytes(url).await?;
        let path = save(videos_dir, &job.file_stem, video_extension(&bytes), &bytes)?;
        remove_pending(videos_dir, &job.job_id)?;
        Ok(saved_text(
            &path,
            bytes.len(),
            &job.model,
            status["usage"]["cost"].as_f64(),
        ))
    }
}

impl Tool for GenerateVideo {
    fn name(&self) -> &'static str {
        "generate_video"
    }

    fn description(&self) -> &'static str {
        "Make a short video from a text description. Expensive and slow (minutes); the user approves each call. \
         If the result says the video is still being made, call again later with its job_id to collect it at no new cost."
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "prompt": {"type": "string", "description": "A full description of the video: scene, subject, motion, camera, light, style. Required unless job_id is given"},
                "duration": {"type": "integer", "description": "Length in whole seconds; the model's default when left out"},
                "resolution": {"type": "string", "description": "For example 480p, 720p or 1080p; the model's default when left out"},
                "aspect_ratio": {"type": "string", "description": "For example 16:9 or 9:16; the model's default when left out"},
                "generate_audio": {"type": "boolean", "description": "Whether the video has sound; the model's default when left out"},
                "file_name": {"type": "string", "description": "File name without folder or ending, for example boat-at-dawn"},
                "job_id": {"type": "string", "description": "The job id from an earlier result that said the video was still being made"}
            }
        })
    }

    fn request(&self, arguments: &Value) -> Request {
        spend_request("GenerateVideo", arguments)
    }

    fn run<'a>(&'a self, arguments: Value, context: &'a ToolContext) -> BoxFuture<'a, ToolOutput> {
        Box::pin(async move { into_output(self.generate(&arguments, context).await) })
    }
}

/// How long to wait before the next poll, or `None` when it is time to
/// hand the job id back.
fn poll_delay(elapsed: Duration) -> Option<Duration> {
    let left = HAND_OVER_AFTER
        .checked_sub(elapsed)
        .filter(|left| !left.is_zero())?;
    let delay = if elapsed < FAST_POLLING_FOR {
        FAST_POLL
    } else {
        SLOW_POLL
    };
    Some(delay.min(left))
}

fn still_running_text(job: &PendingJob) -> String {
    format!(
        "The video is still being made by {}. Job id: {}. Call generate_video with this job_id later to collect it at no new cost.",
        job.model, job.job_id
    )
}

/// The id becomes part of a URL path, so only plain characters pass.
fn check_job_id(job_id: &str) -> Result<()> {
    let plain = job_id
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.');
    if job_id.is_empty() || !plain {
        return Err(Error::new(format!("not a video job id: {job_id}")));
    }
    Ok(())
}

/// MP4 and `QuickTime` files carry `ftyp` at byte 4; `WebM` files start with the EBML magic.
fn video_extension(bytes: &[u8]) -> &'static str {
    match bytes.get(4..12) {
        Some(b"ftypqt  ") => "mov",
        Some(brand) if brand.starts_with(b"ftyp") => "mp4",
        _ if bytes.starts_with(&[0x1A, 0x45, 0xDF, 0xA3]) => "webm",
        _ => "bin",
    }
}

fn pending_file(videos_dir: &Path) -> std::path::PathBuf {
    videos_dir.join("pending-jobs.json")
}

fn read_pending(videos_dir: &Path) -> Result<Vec<PendingJob>> {
    let path = pending_file(videos_dir);
    if !path.exists() {
        return Ok(Vec::new());
    }
    let text = fs::read_to_string(&path).context(format!("reading {}", path.display()))?;
    serde_json::from_str(&text).context(format!("parsing {}", path.display()))
}

fn write_pending(videos_dir: &Path, jobs: &[PendingJob]) -> Result<()> {
    fs::create_dir_all(videos_dir).context(format!("creating {}", videos_dir.display()))?;
    let path = pending_file(videos_dir);
    let text = serde_json::to_string_pretty(jobs).context("encoding the pending video jobs")?;
    fs::write(&path, text).context(format!("writing {}", path.display()))
}

fn find_pending(videos_dir: &Path, job_id: &str) -> Result<Option<PendingJob>> {
    let jobs = read_pending(videos_dir)?;
    Ok(jobs.into_iter().find(|job| job.job_id == job_id))
}

fn add_pending(videos_dir: &Path, job: &PendingJob) -> Result<()> {
    let mut jobs = read_pending(videos_dir)?;
    jobs.push(job.clone());
    write_pending(videos_dir, &jobs)
}

fn remove_pending(videos_dir: &Path, job_id: &str) -> Result<()> {
    let mut jobs = read_pending(videos_dir)?;
    jobs.retain(|job| job.job_id != job_id);
    write_pending(videos_dir, &jobs)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::tests::context;
    use crate::test_server::{self, Route};

    const MP4_START: &[u8] = b"\0\0\0\x18ftypmp42rest-of-the-file";

    #[tokio::test]
    async fn a_started_job_is_polled_downloaded_and_cleared() {
        let (listener, address) = test_server::bind().await;
        let completed = json!({"status": "completed", "unsigned_urls": [format!("{address}/files/job-1")], "usage": {"cost": 0.4}});
        let seen = test_server::serve(
            listener,
            vec![
                Route::new("POST /videos", 202, r#"{"id":"job-1","status":"pending"}"#),
                Route::new("GET /videos/job-1", 200, completed.to_string()),
                Route::new("GET /files/job-1", 200, MP4_START),
            ],
        );
        let tool = GenerateVideo::new(
            "google/veo-4".into(),
            Client::with_key(&address, "k".into()),
        );
        let context = context("video");
        let arguments = json!({"prompt": "a boat at dawn", "duration": 4, "file_name": "boat"});
        let output = tool.run(arguments, &context).await;
        let path = context.session_dir.join("videos/boat.mp4");
        assert_eq!(
            output.text,
            format!(
                "Saved {} (1 KB), model google/veo-4, cost $0.4000",
                path.display()
            )
        );
        assert_eq!(fs::read(&path).unwrap(), MP4_START);
        assert_eq!(
            read_pending(&context.session_dir.join("videos")).unwrap(),
            []
        );
        let start = seen.lock().unwrap()[0].clone();
        assert!(start.contains(r#""duration":4"#), "{start}");
        fs::remove_dir_all(&context.session_dir).unwrap();
    }

    #[tokio::test]
    async fn a_pending_job_is_collected_by_its_id() {
        let routes = vec![Route::new(
            "GET /videos/job-2",
            200,
            r#"{"status":"failed","error":{"message":"blocked by safety"}}"#,
        )];
        let (address, seen) = test_server::start(routes).await;
        let tool = GenerateVideo::new("m".into(), Client::with_key(&address, "k".into()));
        let context = context("collect");
        let videos_dir = context.session_dir.join("videos");
        add_pending(
            &videos_dir,
            &PendingJob {
                job_id: "job-2".into(),
                model: "m".into(),
                file_stem: "x".into(),
            },
        )
        .unwrap();

        let output = tool.run(json!({"job_id": "job-2"}), &context).await;
        assert!(output.is_error);
        assert_eq!(
            output.text,
            "the video job job-2 ended as failed: blocked by safety"
        );
        assert_eq!(read_pending(&videos_dir).unwrap(), []);
        assert_eq!(seen.lock().unwrap().len(), 1, "no new job was started");
        let output = tool.run(json!({"job_id": "../../etc"}), &context).await;
        assert!(output.is_error && output.text.starts_with("not a video job id"));
        fs::remove_dir_all(&context.session_dir).unwrap();
    }

    #[test]
    fn polling_slows_after_a_minute_and_hands_over_at_seven_and_a_half() {
        assert_eq!(poll_delay(Duration::ZERO), Some(FAST_POLL));
        assert_eq!(poll_delay(Duration::from_secs(61)), Some(SLOW_POLL));
        assert_eq!(
            poll_delay(Duration::from_secs(445)),
            Some(Duration::from_secs(5))
        );
        assert_eq!(poll_delay(HAND_OVER_AFTER), None);
        let job = PendingJob {
            job_id: "j".into(),
            model: "m".into(),
            file_stem: "f".into(),
        };
        assert!(still_running_text(&job).contains("Job id: j."));
    }

    #[test]
    fn video_types_come_from_the_first_bytes() {
        assert_eq!(video_extension(MP4_START), "mp4");
        assert_eq!(video_extension(b"\0\0\0\x14ftypqt  "), "mov");
        assert_eq!(video_extension(&[0x1A, 0x45, 0xDF, 0xA3, 0, 0]), "webm");
        assert_eq!(video_extension(b"??"), "bin");
    }
}
