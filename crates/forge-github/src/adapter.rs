use std::collections::BTreeMap;
use std::sync::{Mutex, PoisonError};

use jidoka_domain::checks::{Conclusion, Run};
use jidoka_forge::http::{Client, Conditional};
use jidoka_forge::{Error, Forge, Issue, MAX_PAGES, Repo};
use serde_json::{Value, json};

const PAGE: usize = 100;

/// The last page GitHub serves at 100 an item: it refuses the next with 422.
const GITHUB_MAX_PAGE: usize = 10;

#[derive(Clone)]
struct CachedPage {
    etag: String,
    issues: Vec<Issue>,
    /// Whether the unfiltered JSON page was full (pull requests included), which decides if another page follows.
    full: bool,
}

enum CacheUpdate {
    Keep,
    Store(CachedPage),
    Remove,
}

struct PageOutcome {
    issues: Vec<Issue>,
    full: bool,
    update: CacheUpdate,
}

type PageKey = (String, String, usize);

/// A GitHub at `base`, reached with a token.
pub struct Github {
    client: Client,
    pages: Mutex<BTreeMap<PageKey, CachedPage>>,
}

impl Github {
    /// The API at `base` (`https://api.github.com`, or an Enterprise server's), used with `token`.
    #[must_use]
    pub fn new(base: &str, token: &str) -> Self {
        Self {
            client: Client::new(base, ("Authorization", format!("Bearer {token}"))),
            pages: Mutex::new(BTreeMap::new()),
        }
    }

    fn cached_page(&self, repo: &Repo, page: usize) -> Option<CachedPage> {
        let guard = self.pages.lock().unwrap_or_else(PoisonError::into_inner);
        guard
            .get(&(repo.owner.clone(), repo.name.clone(), page))
            .cloned()
    }

    fn clear_repo_cache(&self, repo: &Repo) {
        let mut guard = self.pages.lock().unwrap_or_else(PoisonError::into_inner);
        guard.retain(|(owner, name, _), _| owner != &repo.owner || name != &repo.name);
    }

    fn commit_pages(&self, repo: &Repo, updates: Vec<(usize, CacheUpdate)>, last_page: usize) {
        let mut guard = self.pages.lock().unwrap_or_else(PoisonError::into_inner);
        for (page, update) in updates {
            let key = (repo.owner.clone(), repo.name.clone(), page);
            match update {
                CacheUpdate::Keep => {}
                CacheUpdate::Store(cached) => {
                    guard.insert(key, cached);
                }
                CacheUpdate::Remove => {
                    guard.remove(&key);
                }
            }
        }
        guard.retain(|(owner, name, page), _| {
            owner != &repo.owner || name != &repo.name || *page <= last_page
        });
    }

    fn fetch_page(&self, repo: &Repo, page: usize) -> Result<PageOutcome, Error> {
        let query = format!(
            "{}/issues?state=open&per_page={PAGE}&page={page}",
            path(repo)
        );
        let cached = self.cached_page(repo, page);
        let etag = cached.as_ref().map(|hit| hit.etag.as_str());
        match self.client.get_conditional(&query, etag)? {
            Conditional::NotModified => {
                let hit = cached.ok_or_else(|| Error::Bad(format!("GET {query}: HTTP 304")))?;
                Ok(PageOutcome {
                    issues: hit.issues,
                    full: hit.full,
                    update: CacheUpdate::Keep,
                })
            }
            Conditional::Modified { body, etag } => {
                let (issues, full) = parse_page(&body)?;
                let update = etag.map_or(CacheUpdate::Remove, |etag| {
                    CacheUpdate::Store(CachedPage {
                        etag,
                        issues: issues.clone(),
                        full,
                    })
                });
                Ok(PageOutcome {
                    issues,
                    full,
                    update,
                })
            }
        }
    }

    fn list_open_issues(&self, repo: &Repo) -> Result<Vec<Issue>, Error> {
        let mut issues = Vec::new();
        let mut updates = Vec::new();
        let mut last_page = 0;
        for page in 1.. {
            if page > GITHUB_MAX_PAGE {
                // GitHub answers 422 for a page past the tenth of 100: say what the limit is, and do not ask.
                return Err(Error::Bad(format!(
                    "GitHub lists at most {} issues and pull requests of a repository by page, and this one has that many open or more",
                    GITHUB_MAX_PAGE * PAGE
                )));
            }
            let outcome = self.fetch_page(repo, page)?;
            updates.push((page, outcome.update));
            issues.extend(outcome.issues);
            last_page = page;
            // A page that is not full is the last: the next would be empty, or refused where GitHub cuts a listing short.
            if !outcome.full {
                break;
            }
        }
        self.commit_pages(repo, updates, last_page);
        Ok(issues)
    }
}

fn parse_page(listing: &Value) -> Result<(Vec<Issue>, bool), Error> {
    let items = listing
        .as_array()
        .ok_or_else(|| Error::Bad(format!("a list of issues was expected: {listing}")))?;
    let mut issues = Vec::new();
    for item in items
        .iter()
        .filter(|item| item.get("pull_request").is_none_or(Value::is_null))
    {
        issues.push(issue_of(item)?);
    }
    Ok((issues, items.len() >= PAGE))
}

fn path(repo: &Repo) -> String {
    format!("/repos/{}/{}", repo.owner, repo.name)
}

fn issue_of(value: &Value) -> Result<Issue, Error> {
    let bad = |what: &str| Error::Bad(format!("an issue without {what}: {value}"));
    Ok(Issue {
        number: value
            .get("number")
            .and_then(Value::as_u64)
            .ok_or_else(|| bad("a number"))?,
        title: value
            .get("title")
            .and_then(Value::as_str)
            .ok_or_else(|| bad("a title"))?
            .to_owned(),
        body: value
            .get("body")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        labels: value
            .get("labels")
            .and_then(Value::as_array)
            .map_or_else(Vec::new, |labels| {
                labels
                    .iter()
                    .filter_map(|label| {
                        label.get("name").and_then(Value::as_str).map(str::to_owned)
                    })
                    .collect()
            }),
        open: value.get("state").and_then(Value::as_str) == Some("open"),
    })
}

fn run_of(value: &Value) -> Result<Run, Error> {
    let bad = |what: &str| Error::Bad(format!("a check run without {what}: {value}"));
    let completed = value.get("status").and_then(Value::as_str) == Some("completed");
    let conclusion = match value.get("conclusion").and_then(Value::as_str) {
        Some("success") if completed => Conclusion::Success,
        Some("failure") if completed => Conclusion::Failure,
        Some("cancelled") if completed => Conclusion::Cancelled,
        Some("timed_out") if completed => Conclusion::TimedOut,
        Some("neutral") if completed => Conclusion::Neutral,
        Some("skipped") if completed => Conclusion::Skipped,
        Some("action_required") => Conclusion::ActionRequired,
        _ => Conclusion::Pending,
    };
    Ok(Run {
        name: value
            .get("name")
            .and_then(Value::as_str)
            .ok_or_else(|| bad("a name"))?
            .to_owned(),
        id: value
            .get("id")
            .and_then(Value::as_u64)
            .ok_or_else(|| bad("an id"))?,
        conclusion,
    })
}

impl Forge for Github {
    fn open_issues(&self, repo: &Repo) -> Result<Vec<Issue>, Error> {
        match self.list_open_issues(repo) {
            Ok(issues) => Ok(issues),
            Err(error) => {
                self.clear_repo_cache(repo);
                Err(error)
            }
        }
    }

    fn create_issue(&self, repo: &Repo, title: &str, body: &str) -> Result<Issue, Error> {
        let created = self.client.call(
            "POST",
            &format!("{}/issues", path(repo)),
            Some(&json!({"title": title, "body": body})),
        )?;
        issue_of(&created)
    }

    fn comment(&self, repo: &Repo, number: u64, body: &str) -> Result<(), Error> {
        self.client
            .call(
                "POST",
                &format!("{}/issues/{number}/comments", path(repo)),
                Some(&json!({"body": body})),
            )
            .map(drop)
    }

    fn set_labels(&self, repo: &Repo, number: u64, labels: &[String]) -> Result<(), Error> {
        self.client
            .call(
                "PUT",
                &format!("{}/issues/{number}/labels", path(repo)),
                Some(&json!({"labels": labels})),
            )
            .map(drop)
    }

    fn close(&self, repo: &Repo, number: u64) -> Result<(), Error> {
        self.client
            .call(
                "PATCH",
                &format!("{}/issues/{number}", path(repo)),
                Some(&json!({"state": "closed"})),
            )
            .map(drop)
    }

    fn check_runs(&self, repo: &Repo, head: &str) -> Result<Vec<Run>, Error> {
        let mut runs = Vec::new();
        for page in 1..=MAX_PAGES {
            // `filter=all` keeps the runs a rerun superseded, which the Factory judges by their ids; the default hides them.
            let answer = self.client.call(
                "GET",
                &format!(
                    "{}/commits/{head}/check-runs?filter=all&per_page={PAGE}&page={page}",
                    path(repo)
                ),
                None,
            )?;
            let items = answer
                .get("check_runs")
                .and_then(Value::as_array)
                .ok_or_else(|| {
                    Error::Bad(format!("a list of check runs was expected: {answer}"))
                })?;
            for item in items {
                runs.push(run_of(item)?);
            }
            if items.len() < PAGE {
                return Ok(runs);
            }
        }
        Err(Error::Bad(format!(
            "the check runs of {head} go on past {MAX_PAGES} pages"
        )))
    }

    fn read_file(&self, repo: &Repo, file: &str) -> Result<Option<String>, Error> {
        let what = format!("{}/{}: {file}", repo.owner, repo.name);
        match self.client.call(
            "GET",
            &format!(
                "{}/contents/{}",
                path(repo),
                jidoka_forge::path_segments(file)
            ),
            None,
        ) {
            Ok(answer) => jidoka_forge::file_of(&answer, &what),
            Err(Error::NotFound(_)) => Ok(None),
            Err(error) => Err(error),
        }
    }
}
