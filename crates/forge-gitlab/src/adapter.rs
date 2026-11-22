use jidoka_forge::http::Client;
use jidoka_forge::{Error, Forge, Issue, Repo};
use serde_json::{Value, json};

const PAGE: usize = 100;

/// A GitLab at `base`, reached with a token.
pub struct Gitlab {
    client: Client,
}

impl Gitlab {
    /// The instance at `base` (`https://gitlab.example.com`), used with `token`.
    #[must_use]
    pub fn new(base: &str, token: &str) -> Self {
        Self {
            client: Client::new(
                &format!("{}/api/v4", base.trim_end_matches('/')),
                ("PRIVATE-TOKEN", token.to_owned()),
            ),
        }
    }
}

/// The project as GitLab names it in a path: `group/name`, with the slash encoded.
fn project(repo: &Repo) -> String {
    format!(
        "/projects/{}%2F{}",
        repo.owner.replace('/', "%2F"),
        repo.name
    )
}

fn issue_of(value: &Value) -> Result<Issue, Error> {
    let bad = |what: &str| Error::Bad(format!("an issue without {what}: {value}"));
    Ok(Issue {
        number: value
            .get("iid")
            .and_then(Value::as_u64)
            .ok_or_else(|| bad("an iid"))?,
        title: value
            .get("title")
            .and_then(Value::as_str)
            .ok_or_else(|| bad("a title"))?
            .to_owned(),
        body: value
            .get("description")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        labels: value
            .get("labels")
            .and_then(Value::as_array)
            .map_or_else(Vec::new, |labels| {
                labels
                    .iter()
                    .filter_map(|label| label.as_str().map(str::to_owned))
                    .collect()
            }),
        open: value.get("state").and_then(Value::as_str) == Some("opened"),
    })
}

impl Forge for Gitlab {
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
                    "{}/issues?state=opened&per_page={PAGE}&page={page}",
                    project(repo)
                ),
                None,
            )?;
            let items = listing
                .as_array()
                .ok_or_else(|| Error::Bad(format!("a list of issues was expected: {listing}")))?;
            for item in items {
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
            &format!("{}/issues", project(repo)),
            Some(&json!({"title": title, "description": body})),
        )?;
        issue_of(&created)
    }

    fn comment(&self, repo: &Repo, number: u64, body: &str) -> Result<(), Error> {
        self.client
            .call(
                "POST",
                &format!("{}/issues/{number}/notes", project(repo)),
                Some(&json!({"body": body})),
            )
            .map(drop)
    }

    fn set_labels(&self, repo: &Repo, number: u64, labels: &[String]) -> Result<(), Error> {
        self.client
            .call(
                "PUT",
                &format!("{}/issues/{number}", project(repo)),
                Some(&json!({"labels": labels.join(",")})),
            )
            .map(drop)
    }

    fn close(&self, repo: &Repo, number: u64) -> Result<(), Error> {
        self.client
            .call(
                "PUT",
                &format!("{}/issues/{number}", project(repo)),
                Some(&json!({"state_event": "close"})),
            )
            .map(drop)
    }

    fn read_file(&self, repo: &Repo, file: &str) -> Result<Option<String>, Error> {
        let what = format!("{}/{}: {file}", repo.owner, repo.name);
        // GitLab names a file by its whole path as one segment, and a branch by a ref: HEAD is the default branch.
        let encoded = jidoka_forge::path_segments(file).replace('/', "%2F");
        match self.client.call(
            "GET",
            &format!("{}/repository/files/{encoded}?ref=HEAD", project(repo)),
            None,
        ) {
            Ok(answer) => jidoka_forge::file_of(&answer, &what),
            Err(Error::NotFound(_)) => Ok(None),
            Err(error) => Err(error),
        }
    }
}
