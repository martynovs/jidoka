use std::collections::BTreeSet;

use jidoka_forge::http::Client;
use jidoka_forge::{Error, Forge, Issue, Repo};
use serde_json::{Value, json};

const PAGE: usize = 50;

/// A Forgejo or Gitea at `base`, reached with a token.
pub struct Forgejo {
    client: Client,
}

impl Forgejo {
    /// The instance at `base` (`https://forge.example.com`), used with `token`.
    #[must_use]
    pub fn new(base: &str, token: &str) -> Self {
        Self {
            client: Client::new(
                &format!("{}/api/v1", base.trim_end_matches('/')),
                ("Authorization", format!("token {token}")),
            ),
        }
    }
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

impl Forge for Forgejo {
    fn open_issues(&self, repo: &Repo) -> Result<Vec<Issue>, Error> {
        let mut issues = Vec::new();
        for page in 1.. {
            if page > jidoka_forge::MAX_PAGES {
                return Err(Error::Bad(format!(
                    "more than {} pages",
                    jidoka_forge::MAX_PAGES
                )));
            }
            let listing = self.client.call(
                "GET",
                &format!(
                    "{}/issues?state=open&type=issues&limit={PAGE}&page={page}",
                    path(repo)
                ),
                None,
            )?;
            let items = listing
                .as_array()
                .ok_or_else(|| Error::Bad(format!("a list of issues was expected: {listing}")))?;
            for item in items
                .iter()
                .filter(|item| item.get("pull_request").is_none_or(Value::is_null))
            {
                issues.push(issue_of(item)?);
            }
            if items.is_empty() {
                break;
            }
        }
        Ok(issues)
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
        // Forgejo and Gitea drop a label name that the repository does not have, without an error: make it have them first.
        let mut known = BTreeSet::new();
        for page in 1.. {
            if page > jidoka_forge::MAX_PAGES {
                return Err(Error::Bad(format!(
                    "more than {} pages",
                    jidoka_forge::MAX_PAGES
                )));
            }
            let listing = self.client.call(
                "GET",
                &format!("{}/labels?limit={PAGE}&page={page}", path(repo)),
                None,
            )?;
            let items = listing
                .as_array()
                .ok_or_else(|| Error::Bad(format!("a list of labels was expected: {listing}")))?;
            known.extend(
                items.iter().filter_map(|label| {
                    label.get("name").and_then(Value::as_str).map(str::to_owned)
                }),
            );
            if items.is_empty() {
                break;
            }
        }
        for label in labels.iter().filter(|label| !known.contains(*label)) {
            self.client.call(
                "POST",
                &format!("{}/labels", path(repo)),
                Some(&json!({"name": label, "color": "#ededed"})),
            )?;
        }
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
