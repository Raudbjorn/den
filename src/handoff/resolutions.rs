//! The comment a Merge or Land Job publishes, from the same Points as the detail.

use super::{Refusal, RefusalReason};
use crate::{
    decide::points::{PointRef, review_points},
    domain::{Observation, WorkItemId},
};

pub(super) fn render(
    item: &WorkItemId,
    observation: &Observation,
    legacy_marker_prefixes: &[String],
) -> Result<String, Refusal> {
    let pr = observation
        .pull_requests
        .iter()
        .find(|pr| pr.id() == *item)
        .ok_or_else(|| Refusal::one(RefusalReason::WorkItemGone))?;
    let points = review_points(
        pr.details.as_ref(),
        pr.author.as_deref(),
        &observation.viewer.login,
        legacy_marker_prefixes,
    );
    if !points.complete() {
        return Err(Refusal::one(RefusalReason::PromptInvalid {
            error: format!(
                "Review Points for {}#{} are incomplete: {}",
                pr.repo,
                pr.number,
                points.unread.join("; ")
            ),
        }));
    }
    let mut lines = vec![format!(
        "## Review resolutions for {}#{}\n",
        pr.repo, pr.number
    )];
    if points.points.is_empty() {
        lines.push("No Review Points were observed.".to_owned());
    }
    for point in points.points {
        let reference = match &point.reference {
            PointRef::Thread { id } => format!("thread {id}"),
            PointRef::Review { review, n: Some(n) } => format!("review {review}.{n}"),
            PointRef::Review { review, n: None } => format!("review {review}"),
        };
        let mut line = format!(
            "- [{}]({}) by {}: {}",
            markdown(&reference),
            destination(point.url.as_deref().unwrap_or(&pr.url)),
            markdown(point.author.as_deref().unwrap_or("unknown author")),
            point.state.label(),
        );
        if let Some(commit) = &point.commit {
            line.push_str(&format!("; commit {}", markdown(commit)));
        }
        if let Some(summary) = &point.summary {
            line.push_str(&format!("; {}", markdown(summary)));
        }
        if let Some(url) = &point.set_by {
            line.push_str(&format!(" ([resolution]({}))", destination(url)));
        }
        lines.push(line);
    }
    Ok(lines.join("\n"))
}

/// Keep every Point on one Markdown line, including the viewer's literal summary.
fn markdown(text: &str) -> String {
    let mut escaped = String::new();
    for c in text.chars() {
        if c.is_ascii_punctuation() {
            escaped.push('\\');
        }
        escaped.push(if c.is_control() { ' ' } else { c });
    }
    escaped
}

fn destination(url: &str) -> String {
    url.replace('(', "%28").replace(')', "%29")
}
