//! GitHub board provider. Projects v2 items and a repository's open issues,
//! using the token already saved under Connectors → GitHub. No new secret.
//!
//! Channel webhooks are signed inbox posts, not GitHub project deliveries,
//! and this process does not receive those deliveries. [`DELIVERY`] is the
//! watcher poll.

use std::io::Read;
use std::path::Path;
use std::time::Duration;

use grokhub_core::board_watch::{BoardCard, BoardProvider, BoardState, ClaimProof, ProjectBoard};
use serde_json::{json, Value};

use crate::harness::{guard_quiet, EgressReq};
use crate::route::providers::{named_key, NamedKey};

/// The app does not receive GitHub project webhooks, so the watcher polls.
pub const DELIVERY: &str = "poll";

const API: &str = "https://api.github.com";
const SAVE_FIRST: &str = "Save a GitHub token first.";
const BAD_BOARD: &str = "A GitHub board is owner/repo or project:owner/number.";
const TIMEOUT: Duration = Duration::from_secs(20);
const ANSWER_CAP: u64 = 2 * 1024 * 1024;
const PAGE: &str = "50";
/// Open issues read per page, and the most pages a poll reads.
const ISSUE_PAGE: usize = 100;
const ISSUE_PAGES: usize = 10;

const PROJECT_QUERY: &str = "query($login:String!,$number:Int!){repositoryOwner(login:$login){... on ProjectV2Owner{projectV2(number:$number){id items(first:100){nodes{id content{__typename ... on Issue{number title url assignees(first:10){nodes{login}} labels(first:20){nodes{name}}} ... on PullRequest{number title url assignees(first:10){nodes{login}} labels(first:20){nodes{name}}}}} fieldValues(first:20){nodes{... on ProjectV2ItemFieldSingleSelectValue{name field{... on ProjectV2SingleSelectField{name}}} ... on ProjectV2ItemFieldTextValue{text field{... on ProjectV2Field{name}}}}}} fields(first:30){nodes{... on ProjectV2SingleSelectField{id name options{id name}} ... on ProjectV2Field{id name}}}}}}}";

const PROJECT_MUTATION: &str = "mutation($input:UpdateProjectV2ItemFieldValueInput!){updateProjectV2ItemFieldValue(input:$input){projectV2Item{id}}}";

const PROJECT_SEARCH: &str =
    "query($q:String!){viewer{login projectsV2(first:20,query:$q){nodes{number title}}}}";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoardHit {
    pub id: String,
    pub title: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct GhCall {
    pub method: &'static str,
    pub path: String,
    pub body: Option<Value>,
}

pub trait GithubCall: Send + Sync {
    fn call(&self, req: &GhCall) -> Result<Value, String>;
}

pub struct LiveGithub;

impl GithubCall for LiveGithub {
    fn call(&self, req: &GhCall) -> Result<Value, String> {
        call_at(&crate::perm::config_dir(), API, true, req)
    }
}

pub struct GithubBoard<C> {
    call: C,
}

impl GithubBoard<LiveGithub> {
    pub fn live() -> Self {
        Self { call: LiveGithub }
    }
}

impl<C> GithubBoard<C> {
    pub fn new(call: C) -> Self {
        Self { call }
    }
}

impl<C: GithubCall> GithubBoard<C> {
    /// Repos and Projects v2 whose name contains `query`. An empty query
    /// does not call GitHub.
    pub fn list_boards(&self, query: &str) -> Result<Vec<BoardHit>, String> {
        let query = query.trim();
        if query.is_empty() {
            return Ok(Vec::new());
        }
        let repos = self.call.call(&GhCall {
            method: "GET",
            path: format!("/user/repos?per_page={PAGE}&sort=updated"),
            body: None,
        })?;
        let projects = checked(self.call.call(&GhCall {
            method: "POST",
            path: "/graphql".into(),
            body: Some(json!({
                "query": PROJECT_SEARCH,
                "variables": { "q": query }
            })),
        })?)?;
        Ok(hits_from(&repos, &projects, query))
    }
}

enum BoardRef {
    Issues { owner: String, repo: String },
    Project { owner: String, number: u32 },
}

/// `owner/repo` or `project:owner/number`.
pub fn parse_board_id(id: &str) -> Result<(), String> {
    parse_board(id).map(|_| ())
}

fn parse_board(id: &str) -> Result<BoardRef, String> {
    let id = id.trim();
    if let Some(rest) = id.strip_prefix("project:") {
        let Some((owner, number)) = rest.split_once('/') else {
            return Err(BAD_BOARD.into());
        };
        if number.contains('/') {
            return Err(BAD_BOARD.into());
        }
        github_name(owner)?;
        let number: u32 = number.parse().map_err(|_| BAD_BOARD.to_string())?;
        if number == 0 {
            return Err(BAD_BOARD.into());
        }
        return Ok(BoardRef::Project {
            owner: owner.to_string(),
            number,
        });
    }
    let Some((owner, repo)) = id.split_once('/') else {
        return Err(BAD_BOARD.into());
    };
    if repo.contains('/') {
        return Err(BAD_BOARD.into());
    }
    github_name(owner)?;
    github_name(repo)?;
    Ok(BoardRef::Issues {
        owner: owner.to_string(),
        repo: repo.to_string(),
    })
}

fn github_name(name: &str) -> Result<(), String> {
    let ok = !name.is_empty()
        && name.len() <= 100
        && !name.contains("..")
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.');
    if ok {
        Ok(())
    } else {
        Err(BAD_BOARD.into())
    }
}

fn is_mine(logins: &[String], labels: &[String], mine: &str) -> bool {
    !mine.is_empty()
        && (logins.iter().any(|login| login == mine) || labels.iter().any(|label| label == mine))
}

fn issue_status(labels: &[String], config: &ProjectBoard) -> String {
    for lane in [&config.in_progress, &config.done, &config.blocked] {
        if labels.iter().any(|label| label == lane) {
            return lane.clone();
        }
    }
    labels
        .iter()
        .find(|label| label.as_str() != config.mine)
        .cloned()
        .unwrap_or_default()
}

fn next_labels(current: &[String], config: &ProjectBoard, lane: &str) -> Vec<String> {
    let lanes = [
        config.in_progress.as_str(),
        config.done.as_str(),
        config.blocked.as_str(),
    ];
    let mut out: Vec<String> = current
        .iter()
        .filter(|name| !lanes.contains(&name.as_str()))
        .cloned()
        .collect();
    if !lane.is_empty() && !out.iter().any(|name| name == lane) {
        out.push(lane.to_string());
    }
    out
}

fn released_labels(current: &[String], config: &ProjectBoard, previous: &str) -> Vec<String> {
    let mut out = next_labels(current, config, "");
    if !previous.is_empty() && !out.iter().any(|name| name == previous) {
        out.push(previous.to_string());
    }
    out
}

fn note_text(pr_url: Option<&str>, reason: &str) -> String {
    match (pr_url.filter(|url| !url.is_empty()), reason.is_empty()) {
        (Some(url), true) => url.to_string(),
        (Some(url), false) => format!("{url}\n{reason}"),
        (None, false) => reason.to_string(),
        (None, true) => String::new(),
    }
}

struct LoadedItem {
    id: String,
    title: String,
    url: String,
    logins: Vec<String>,
    labels: Vec<String>,
    status: String,
}

struct LoadedProject {
    project_id: String,
    status_field: String,
    options: Vec<(String, String)>,
    text_field: Option<String>,
    items: Vec<LoadedItem>,
}

impl<C: GithubCall> BoardProvider for GithubBoard<C> {
    fn id(&self) -> &str {
        "github"
    }

    fn list_mine(&self, config: &ProjectBoard) -> Result<Vec<BoardCard>, String> {
        match parse_board(&config.board_id)? {
            BoardRef::Issues { owner, repo } => {
                let mut issues = Vec::new();
                for page in 1..=ISSUE_PAGES {
                    let raw = self.call.call(&GhCall {
                        method: "GET",
                        path: format!(
                            "/repos/{owner}/{repo}/issues?state=open&per_page={ISSUE_PAGE}&page={page}"
                        ),
                        body: None,
                    })?;
                    let rows = as_list(raw)?;
                    let last = rows.len() < ISSUE_PAGE;
                    issues.extend(rows);
                    if last {
                        break;
                    }
                }
                Ok(cards_from_issues(&issues, &owner, &repo, config))
            }
            BoardRef::Project { owner, number } => {
                let loaded = self.load_project(&owner, number, config)?;
                Ok(cards_from_project(&loaded, config))
            }
        }
    }

    fn claim(&self, config: &ProjectBoard, card: &BoardCard) -> Result<ClaimProof, String> {
        self.write_status(config, card, &BoardState::InProgress, None)?;
        let fresh = match self.reread(config, card) {
            Ok(fresh) => fresh,
            Err(err) => {
                let _ = self.release(config, card);
                return Err(err);
            }
        };
        Ok(ClaimProof {
            confirmed: fresh.status == config.in_progress && fresh.assignee == config.mine,
        })
    }

    fn write_status(
        &self,
        config: &ProjectBoard,
        card: &BoardCard,
        state: &BoardState,
        pr_url: Option<&str>,
    ) -> Result<(), String> {
        match state {
            BoardState::InProgress => self.set_lane(config, card, &config.in_progress),
            BoardState::Pr => {
                let url = pr_url.ok_or("a PR link needs a url")?;
                self.set_note(config, card, url)
            }
            BoardState::Done { reason } => {
                self.set_lane(config, card, &config.done)?;
                self.set_note(config, card, &note_text(pr_url, reason))
            }
            BoardState::Blocked { reason } => {
                self.set_lane(config, card, &config.blocked)?;
                self.set_note(config, card, reason)
            }
        }
    }

    fn release(&self, config: &ProjectBoard, card: &BoardCard) -> Result<(), String> {
        match parse_board(&config.board_id)? {
            BoardRef::Issues { owner, repo } => {
                let number = issue_number(card)?;
                let issue = as_issue(self.get_issue(&owner, &repo, number)?)?;
                let labels = released_labels(&label_names(&issue), config, &card.status);
                self.put_labels(&owner, &repo, number, &labels)?;
                Ok(())
            }
            BoardRef::Project { owner, number } => {
                if card.status.is_empty() {
                    return Ok(());
                }
                self.set_project_status(&owner, number, card, &card.status, config)
            }
        }
    }
}

impl<C: GithubCall> GithubBoard<C> {
    fn reread(&self, config: &ProjectBoard, card: &BoardCard) -> Result<BoardCard, String> {
        let cards = self.list_mine(config)?;
        cards
            .into_iter()
            .find(|row| row.id == card.id)
            .ok_or_else(|| "GitHub claim was not visible on the next read.".into())
    }

    fn set_lane(&self, config: &ProjectBoard, card: &BoardCard, lane: &str) -> Result<(), String> {
        match parse_board(&config.board_id)? {
            BoardRef::Issues { owner, repo } => {
                let number = issue_number(card)?;
                let issue = as_issue(self.get_issue(&owner, &repo, number)?)?;
                let labels = next_labels(&label_names(&issue), config, lane);
                self.put_labels(&owner, &repo, number, &labels)?;
                Ok(())
            }
            BoardRef::Project { owner, number } => {
                self.set_project_status(&owner, number, card, lane, config)
            }
        }
    }

    fn set_note(&self, config: &ProjectBoard, card: &BoardCard, text: &str) -> Result<(), String> {
        if text.is_empty() {
            return Ok(());
        }
        match parse_board(&config.board_id)? {
            BoardRef::Issues { owner, repo } => {
                let number = issue_number(card)?;
                let _ = self.call.call(&GhCall {
                    method: "POST",
                    path: format!("/repos/{owner}/{repo}/issues/{number}/comments"),
                    body: Some(json!({ "body": text })),
                })?;
                Ok(())
            }
            BoardRef::Project { owner, number } => {
                let loaded = self.load_project(&owner, number, config)?;
                let field = loaded
                    .text_field
                    .ok_or_else(|| format!("project has no {} field", config.pr_property))?;
                self.mutate(
                    &loaded.project_id,
                    &card.id,
                    &field,
                    json!({ "text": text }),
                )
            }
        }
    }

    fn set_project_status(
        &self,
        owner: &str,
        number: u32,
        card: &BoardCard,
        lane: &str,
        config: &ProjectBoard,
    ) -> Result<(), String> {
        let loaded = self.load_project(owner, number, config)?;
        let option = loaded
            .options
            .iter()
            .find(|(_, name)| name == lane)
            .map(|(id, _)| id.clone())
            .ok_or_else(|| format!("project status has no option {lane}"))?;
        self.mutate(
            &loaded.project_id,
            &card.id,
            &loaded.status_field,
            json!({ "singleSelectOptionId": option }),
        )
    }

    fn load_project(
        &self,
        owner: &str,
        number: u32,
        config: &ProjectBoard,
    ) -> Result<LoadedProject, String> {
        let raw = checked(self.call.call(&GhCall {
            method: "POST",
            path: "/graphql".into(),
            body: Some(json!({
                "query": PROJECT_QUERY,
                "variables": { "login": owner, "number": number }
            })),
        })?)?;
        parse_project(&raw, config)
    }

    fn get_issue(&self, owner: &str, repo: &str, number: u64) -> Result<Value, String> {
        self.call.call(&GhCall {
            method: "GET",
            path: format!("/repos/{owner}/{repo}/issues/{number}"),
            body: None,
        })
    }

    fn put_labels(
        &self,
        owner: &str,
        repo: &str,
        number: u64,
        labels: &[String],
    ) -> Result<(), String> {
        let _ = self.call.call(&GhCall {
            method: "PUT",
            path: format!("/repos/{owner}/{repo}/issues/{number}/labels"),
            body: Some(json!({ "labels": labels })),
        })?;
        Ok(())
    }

    fn mutate(
        &self,
        project_id: &str,
        item_id: &str,
        field_id: &str,
        value: Value,
    ) -> Result<(), String> {
        let raw = checked(self.call.call(&GhCall {
            method: "POST",
            path: "/graphql".into(),
            body: Some(json!({
                "query": PROJECT_MUTATION,
                "variables": {
                    "input": {
                        "projectId": project_id,
                        "itemId": item_id,
                        "fieldId": field_id,
                        "value": value
                    }
                }
            })),
        })?)?;
        let id = raw
            .pointer("/data/updateProjectV2ItemFieldValue/projectV2Item/id")
            .and_then(Value::as_str)
            .unwrap_or("");
        if id.is_empty() {
            return Err("GitHub did not update the project item.".into());
        }
        Ok(())
    }
}

fn cards_from_issues(
    rows: &[Value],
    owner: &str,
    repo: &str,
    config: &ProjectBoard,
) -> Vec<BoardCard> {
    rows.iter()
        .filter(|row| !matches!(row.get("pull_request"), Some(Value::Object(_))))
        .filter_map(|row| {
            let number = row.get("number").and_then(Value::as_u64)?;
            let logins = logins_of(row.get("assignees"));
            let labels = label_names(row);
            if !is_mine(&logins, &labels, &config.mine) {
                return None;
            }
            let id = row
                .get("node_id")
                .and_then(Value::as_str)
                .filter(|id| !id.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| format!("issue-{number}"));
            let url = row
                .get("html_url")
                .and_then(Value::as_str)
                .filter(|url| !url.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| format!("https://github.com/{owner}/{repo}/issues/{number}"));
            let title = row
                .get("title")
                .and_then(Value::as_str)
                .filter(|title| !title.is_empty())
                .unwrap_or(&id)
                .to_string();
            Some(BoardCard {
                id,
                title,
                url,
                assignee: config.mine.clone(),
                status: issue_status(&labels, config),
            })
        })
        .collect()
}

fn cards_from_project(project: &LoadedProject, config: &ProjectBoard) -> Vec<BoardCard> {
    project
        .items
        .iter()
        .filter(|item| is_mine(&item.logins, &item.labels, &config.mine))
        .map(|item| BoardCard {
            id: item.id.clone(),
            title: if item.title.is_empty() {
                item.id.clone()
            } else {
                item.title.clone()
            },
            url: item.url.clone(),
            assignee: config.mine.clone(),
            status: item.status.clone(),
        })
        .collect()
}

fn parse_project(value: &Value, config: &ProjectBoard) -> Result<LoadedProject, String> {
    let project = value
        .pointer("/data/repositoryOwner/projectV2")
        .filter(|node| !node.is_null())
        .ok_or_else(|| "GitHub project not found.".to_string())?;
    let project_id = text_at(project, "id");
    if project_id.is_empty() {
        return Err("GitHub project not found.".into());
    }
    let (status_field, options, text_field) = fields_of(project, config);
    if status_field.is_empty() {
        return Err(format!("project has no {} field", config.status_property));
    }
    let nodes = project
        .pointer("/items/nodes")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let items = nodes
        .iter()
        .filter_map(|node| item_from(node, &config.status_property))
        .collect();
    Ok(LoadedProject {
        project_id,
        status_field,
        options,
        text_field,
        items,
    })
}

fn fields_of(
    project: &Value,
    config: &ProjectBoard,
) -> (String, Vec<(String, String)>, Option<String>) {
    let mut status_field = String::new();
    let mut options = Vec::new();
    let mut text_field = None;
    let nodes = project
        .pointer("/fields/nodes")
        .and_then(Value::as_array)
        .into_iter()
        .flatten();
    for node in nodes {
        let name = text_at(node, "name");
        let id = text_at(node, "id");
        if id.is_empty() {
            continue;
        }
        if name == config.status_property && status_field.is_empty() {
            if let Some(opts) = node.get("options").and_then(Value::as_array) {
                status_field = id;
                options = opts
                    .iter()
                    .filter_map(|opt| {
                        let id = text_at(opt, "id");
                        let name = text_at(opt, "name");
                        (!id.is_empty() && !name.is_empty()).then_some((id, name))
                    })
                    .collect();
            }
        } else if name == config.pr_property
            && text_field.is_none()
            && node.get("options").is_none()
        {
            text_field = Some(id);
        }
    }
    (status_field, options, text_field)
}

fn item_from(node: &Value, status_property: &str) -> Option<LoadedItem> {
    let id = text_at(node, "id");
    if id.is_empty() {
        return None;
    }
    let content = node.get("content")?;
    if content.is_null() {
        return None;
    }
    let status = node
        .pointer("/fieldValues/nodes")
        .and_then(Value::as_array)
        .map(|nodes| {
            nodes
                .iter()
                .find(|value| {
                    text_at(value.get("field").unwrap_or(&Value::Null), "name") == status_property
                })
                .map(|value| text_at(value, "name"))
                .unwrap_or_default()
        })
        .unwrap_or_default();
    Some(LoadedItem {
        id,
        title: text_at(content, "title"),
        url: text_at(content, "url"),
        logins: logins_of(content.pointer("/assignees/nodes")),
        labels: label_names(content.get("labels").unwrap_or(&Value::Null)),
        status,
    })
}

fn label_names(value: &Value) -> Vec<String> {
    let array = value
        .as_array()
        .or_else(|| value.get("nodes").and_then(Value::as_array))
        .or_else(|| value.get("labels").and_then(Value::as_array))
        .or_else(|| value.pointer("/labels/nodes").and_then(Value::as_array));
    array
        .into_iter()
        .flatten()
        .filter_map(|item| {
            item.as_str()
                .map(str::to_string)
                .or_else(|| item.get("name").and_then(Value::as_str).map(str::to_string))
        })
        .filter(|name| !name.is_empty())
        .collect()
}

fn logins_of(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|row| row.get("login").and_then(Value::as_str).map(str::to_string))
        .filter(|login| !login.is_empty())
        .collect()
}

fn text_at(value: &Value, key: &str) -> String {
    value
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string()
}

fn issue_number(card: &BoardCard) -> Result<u64, String> {
    let path = card.url.split(['?', '#']).next().unwrap_or(&card.url);
    path.rsplit('/')
        .find(|part| !part.is_empty())
        .and_then(|part| part.parse().ok())
        .ok_or_else(|| format!("issue url has no number: {}", card.url))
}

fn as_list(value: Value) -> Result<Vec<Value>, String> {
    value.as_array().cloned().ok_or_else(|| {
        let message = value
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("Couldn't read issues.");
        format!("GitHub answered {message}.")
    })
}

fn as_issue(value: Value) -> Result<Value, String> {
    if value.get("number").is_none() {
        let message = value
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("Couldn't read the issue.");
        return Err(format!("GitHub answered {message}."));
    }
    Ok(value)
}

fn checked(value: Value) -> Result<Value, String> {
    if let Some(message) = value
        .get("errors")
        .and_then(Value::as_array)
        .and_then(|rows| rows.first())
        .and_then(|row| row.get("message"))
        .and_then(Value::as_str)
        .filter(|message| !message.is_empty())
    {
        return Err(format!("GitHub answered {message}."));
    }
    Ok(value)
}

fn hits_from(repos: &Value, projects: &Value, query: &str) -> Vec<BoardHit> {
    let needle = query.to_ascii_lowercase();
    let mut out = Vec::new();
    if let Some(rows) = repos.as_array() {
        for row in rows {
            let name = text_at(row, "full_name");
            if name.to_ascii_lowercase().contains(&needle) {
                push_hit(
                    &mut out,
                    BoardHit {
                        id: name.clone(),
                        title: name,
                    },
                );
            }
        }
    }
    let login = projects
        .pointer("/data/viewer/login")
        .and_then(Value::as_str)
        .unwrap_or("");
    if let Some(nodes) = projects
        .pointer("/data/viewer/projectsV2/nodes")
        .and_then(Value::as_array)
    {
        for node in nodes {
            let title = text_at(node, "title");
            let number = node.get("number").and_then(Value::as_u64).unwrap_or(0);
            if login.is_empty() || number == 0 || !title.to_ascii_lowercase().contains(&needle) {
                continue;
            }
            push_hit(
                &mut out,
                BoardHit {
                    id: format!("project:{login}/{number}"),
                    title,
                },
            );
        }
    }
    out
}

fn push_hit(out: &mut Vec<BoardHit>, hit: BoardHit) {
    if hit.id.is_empty() || out.iter().any(|row| row.id == hit.id) {
        return;
    }
    out.push(hit);
}

fn call_at(
    config_dir: &Path,
    base: &str,
    public_only: bool,
    req: &GhCall,
) -> Result<Value, String> {
    api_path(&req.path)?;
    if public_only && base != API {
        return Err("GitHub calls stay on api.github.com.".into());
    }
    if !matches!(req.method, "GET" | "POST" | "PUT") {
        return Err("GitHub method is GET, POST, or PUT.".into());
    }
    let token = named_key(config_dir, NamedKey::GithubToken)?.ok_or(SAVE_FIRST)?;
    let base = base.trim_end_matches('/');
    let url = format!("{base}{}", req.path);
    guard_quiet(config_dir, &EgressReq::new(&url, &[]))?;
    let agent = grokhub_core::http::agent(grokhub_core::http::Opts {
        overall: Some(TIMEOUT),
        redirects: 0,
        public_only,
        ..Default::default()
    });
    let request = match req.method {
        "GET" => agent.get(&url),
        "POST" => agent.post(&url),
        "PUT" => agent.put(&url),
        _ => return Err("GitHub method is GET, POST, or PUT.".into()),
    };
    let request = request
        .header("authorization", &format!("Bearer {}", token.as_str()))
        .header("accept", "application/vnd.github+json")
        .header("x-github-api-version", "2022-11-28")
        .header("user-agent", crate::USER_AGENT)
        .any_status();
    let response = if let Some(body) = &req.body {
        request.send_json(body)
    } else {
        request.call()
    }
    .map_err(|err| scrub(&reach(&err), token.as_str()))?;
    let status = response.status();
    let mut raw = Vec::new();
    response
        .into_reader()
        .take(ANSWER_CAP + 1)
        .read_to_end(&mut raw)
        .map_err(|_| "Couldn't read GitHub's answer.".to_string())?;
    if raw.len() as u64 > ANSWER_CAP {
        return Err("GitHub's answer was too large to read.".into());
    }
    if !(200..300).contains(&status) {
        let message = serde_json::from_slice::<Value>(&raw)
            .ok()
            .and_then(|value| value.get("message")?.as_str().map(str::to_string))
            .map(|message| message.chars().take(160).collect::<String>())
            .unwrap_or_default();
        let line = if message.trim().is_empty() {
            format!("GitHub answered {status}.")
        } else {
            format!("GitHub answered {status}. {}", message.trim())
        };
        return Err(scrub(&line, token.as_str()));
    }
    serde_json::from_slice(&raw).map_err(|_| "Couldn't read GitHub's answer.".into())
}

fn api_path(path: &str) -> Result<(), String> {
    if path.starts_with('/')
        && !path.contains("://")
        && !path.contains("..")
        && !path.contains(['\\', ' '])
    {
        Ok(())
    } else {
        Err("GitHub path is not an API path.".into())
    }
}

fn reach(err: &grokhub_core::http::Error) -> String {
    match err {
        grokhub_core::http::Error::Transport { .. } => "Couldn't reach GitHub.".into(),
        grokhub_core::http::Error::Status { code, .. } => format!("GitHub answered {code}."),
    }
}

fn scrub(text: &str, secret: &str) -> String {
    if secret.is_empty() {
        text.to_string()
    } else {
        text.replace(secret, "••••")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::route::providers::{set_named_key, use_vault_for, MemoryVault};
    use grokhub_core::board_watch::{
        exercise_contract, save_config, tick, Registry, WatchConfig, DEFAULT_POLL_MS,
    };
    use std::collections::VecDeque;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};

    const FAKE: &str = "sk-abcdefghijklmnopqrstuv";

    struct IssueHub {
        issues: Mutex<Vec<Value>>,
        calls: Mutex<Vec<String>>,
        /// When false, a label write is recorded and then ignored.
        apply: std::sync::atomic::AtomicBool,
    }

    impl IssueHub {
        fn new(issues: Vec<Value>) -> Self {
            Self {
                issues: Mutex::new(issues),
                calls: Mutex::new(Vec::new()),
                apply: std::sync::atomic::AtomicBool::new(true),
            }
        }

        fn note(&self, req: &GhCall) {
            let line = match &req.body {
                Some(body) => format!("{} {} {body}", req.method, req.path),
                None => format!("{} {}", req.method, req.path),
            };
            self.calls.lock().unwrap().push(line);
        }
    }

    impl GithubCall for IssueHub {
        fn call(&self, req: &GhCall) -> Result<Value, String> {
            self.note(req);
            if let Some((_, query)) = req.path.split_once('?') {
                let param = |key: &str| {
                    query
                        .split('&')
                        .find_map(|pair| pair.strip_prefix(key))
                        .and_then(|v| v.parse::<usize>().ok())
                };
                let (per, page) = (
                    param("per_page=").unwrap_or(30),
                    param("page=").unwrap_or(1),
                );
                let issues = self.issues.lock().unwrap();
                let rows = issues.iter().skip(per * (page - 1)).take(per).cloned();
                return Ok(Value::Array(rows.collect()));
            }
            if req.path.ends_with("/comments") {
                return Ok(json!({ "id": 1 }));
            }
            if let Some(issue_path) = req.path.strip_suffix("/labels") {
                let number = issue_path
                    .rsplit('/')
                    .next()
                    .and_then(|part| part.parse::<u64>().ok());
                let labels = req
                    .body
                    .as_ref()
                    .and_then(|body| body.get("labels"))
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                let mut issues = self.issues.lock().unwrap();
                let issue = issues
                    .iter_mut()
                    .find(|issue| issue.get("number").and_then(Value::as_u64) == number)
                    .ok_or_else(|| format!("missing issue {issue_path}"))?;
                if self.apply.load(std::sync::atomic::Ordering::SeqCst) {
                    issue["labels"] = Value::Array(
                        labels
                            .iter()
                            .filter_map(|label| label.as_str().map(|name| json!({ "name": name })))
                            .collect(),
                    );
                }
                return Ok(issue["labels"].clone());
            }
            if let Some(number) = req
                .path
                .rsplit('/')
                .next()
                .and_then(|part| part.parse::<u64>().ok())
            {
                return self
                    .issues
                    .lock()
                    .unwrap()
                    .iter()
                    .find(|issue| issue.get("number").and_then(Value::as_u64) == Some(number))
                    .cloned()
                    .ok_or_else(|| format!("missing issue {number}"));
            }
            Err(format!("unexpected {}", req.path))
        }
    }

    fn issue(node: &str, number: u64, login: &str, labels: &[&str], pull: bool) -> Value {
        let mut row = json!({
            "node_id": node,
            "number": number,
            "title": format!("Card {node}"),
            "html_url": format!("https://github.com/acme/widgets/issues/{number}"),
            "assignees": if login.is_empty() { json!([]) } else { json!([{"login": login}]) },
            "labels": labels.iter().map(|name| json!({"name": name})).collect::<Vec<_>>()
        });
        if pull {
            row["pull_request"] =
                json!({ "url": "https://api.github.com/repos/acme/widgets/pulls/9" });
        }
        row
    }

    fn repo_board() -> ProjectBoard {
        ProjectBoard::github("proj-1", "acme/widgets", "Code")
    }

    #[test]
    fn a_card_past_the_first_hundred_open_issues_is_listed() {
        let mut rows: Vec<Value> = (1..=140)
            .map(|n| issue(&format!("card-{n}"), n, "someone", &["bug"], false))
            .collect();
        rows.push(issue("card-mine", 141, "Code", &["Ready"], false));
        let provider = GithubBoard::new(IssueHub::new(rows));
        let mine: Vec<String> = provider
            .list_mine(&repo_board())
            .unwrap()
            .into_iter()
            .map(|card| card.id)
            .collect();
        assert_eq!(mine, ["card-mine"]);
        assert_eq!(
            *provider.call.calls.lock().unwrap(),
            [
                "GET /repos/acme/widgets/issues?state=open&per_page=100&page=1",
                "GET /repos/acme/widgets/issues?state=open&per_page=100&page=2",
            ]
        );
    }

    #[test]
    fn issues_pass_the_shared_contract_and_leave_other_cards_alone() {
        let hub = IssueHub::new(vec![
            issue("card-mine", 7, "Code", &["Ready"], false),
            issue("card-other", 8, "someone", &["bug"], false),
            issue("card-pr", 9, "Code", &["Ready"], true),
        ]);
        let provider = GithubBoard::new(hub);
        exercise_contract(&provider, &repo_board()).unwrap();
        let calls = provider.call.calls.lock().unwrap().clone();
        assert_eq!(
            calls,
            vec![
                "GET /repos/acme/widgets/issues?state=open&per_page=100&page=1".to_string(),
                "GET /repos/acme/widgets/issues/7".to_string(),
                format!(
                    "PUT /repos/acme/widgets/issues/7/labels {}",
                    json!({ "labels": ["Ready", "In Progress"] })
                ),
                "GET /repos/acme/widgets/issues?state=open&per_page=100&page=1".to_string(),
                "GET /repos/acme/widgets/issues/7".to_string(),
                format!(
                    "PUT /repos/acme/widgets/issues/7/labels {}",
                    json!({ "labels": ["Ready", "In Progress"] })
                ),
                format!(
                    "POST /repos/acme/widgets/issues/7/comments {}",
                    json!({ "body": "https://example.com/pr/1" })
                ),
                "GET /repos/acme/widgets/issues/7".to_string(),
                format!(
                    "PUT /repos/acme/widgets/issues/7/labels {}",
                    json!({ "labels": ["Ready", "Done"] })
                ),
                format!(
                    "POST /repos/acme/widgets/issues/7/comments {}",
                    json!({ "body": "https://example.com/pr/1\nshipped" })
                ),
                "GET /repos/acme/widgets/issues/7".to_string(),
                format!(
                    "PUT /repos/acme/widgets/issues/7/labels {}",
                    json!({ "labels": ["Ready", "Blocked"] })
                ),
                format!(
                    "POST /repos/acme/widgets/issues/7/comments {}",
                    json!({ "body": "needs a decision" })
                ),
                "GET /repos/acme/widgets/issues/7".to_string(),
                format!(
                    "PUT /repos/acme/widgets/issues/7/labels {}",
                    json!({ "labels": ["Ready"] })
                ),
            ]
        );
        assert!(calls
            .iter()
            .all(|line| !line.contains("/issues/8") && !line.contains("/issues/9")));
        let labels = label_names(
            provider
                .call
                .issues
                .lock()
                .unwrap()
                .iter()
                .find(|row| row["number"] == 7)
                .unwrap(),
        );
        assert_eq!(labels, vec!["Ready".to_string()]);
    }

    #[test]
    fn a_label_counts_as_mine_and_a_pull_request_does_not() {
        let hub = IssueHub::new(vec![
            issue("card-mine", 7, "", &["Code", "Ready"], false),
            issue("card-case", 8, "code", &["ready"], false),
            issue("card-pr", 9, "Code", &["Ready"], true),
        ]);
        let cards = GithubBoard::new(hub).list_mine(&repo_board()).unwrap();
        assert_eq!(cards.len(), 1);
        assert_eq!(cards[0].id, "card-mine");
        assert_eq!(cards[0].assignee, "Code");
        assert_eq!(cards[0].status, "Ready");
        assert_eq!(cards[0].url, "https://github.com/acme/widgets/issues/7");
    }

    #[test]
    fn a_poll_starts_the_ready_issue_and_leaves_done_and_blocked_labels_alone() {
        let dir = temp_dir("lanes");
        save_config(
            &dir,
            &WatchConfig {
                enabled: true,
                poll_ms: DEFAULT_POLL_MS,
                projects: vec![repo_board()],
            },
        )
        .unwrap();
        let provider = Arc::new(GithubBoard::new(IssueHub::new(vec![
            issue("card-ready", 7, "Code", &["Ready"], false),
            issue("card-done", 8, "Code", &["Done"], false),
            issue("card-blocked", 9, "", &["Code", "Blocked"], false),
        ])));
        let mut registry = Registry::new();
        registry.insert(provider.clone());
        let mut opened = Vec::new();
        let seen = tick(&dir, &registry, 1_800_000_000_000, 7, &mut |order| {
            opened.push(order.card_id.clone());
            Ok("shell-board-1".into())
        });
        assert_eq!(opened, vec!["card-ready".to_string()]);
        assert!(seen.errors.is_empty(), "{:?}", seen.errors);
        let labels_of = |number: u64| {
            label_names(
                provider
                    .call
                    .issues
                    .lock()
                    .unwrap()
                    .iter()
                    .find(|row| row["number"] == number)
                    .unwrap(),
            )
        };
        assert_eq!(labels_of(7), vec!["Ready", "In Progress"]);
        assert_eq!(labels_of(8), vec!["Done"]);
        assert_eq!(labels_of(9), vec!["Code", "Blocked"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_claim_that_does_not_stick_is_not_confirmed() {
        let hub = IssueHub::new(vec![issue("card-mine", 7, "Code", &["Ready"], false)]);
        hub.apply.store(false, std::sync::atomic::Ordering::SeqCst);
        let provider = GithubBoard::new(hub);
        let card = provider.list_mine(&repo_board()).unwrap().remove(0);
        let proof = provider.claim(&repo_board(), &card).unwrap();
        assert!(!proof.confirmed);
        let labels = label_names(&provider.call.issues.lock().unwrap()[0]);
        assert_eq!(labels, vec!["Ready".to_string()]);
    }

    #[test]
    fn a_claim_whose_read_back_fails_puts_the_labels_back() {
        /// Issues whose open-issue list fails, so a claim cannot read back.
        struct NoList(IssueHub);
        impl GithubCall for NoList {
            fn call(&self, req: &GhCall) -> Result<Value, String> {
                if req.path.contains('?') {
                    self.0.note(req);
                    return Err("GitHub answered 502.".into());
                }
                self.0.call(req)
            }
        }
        let provider = GithubBoard::new(NoList(IssueHub::new(vec![issue(
            "card-mine",
            7,
            "Code",
            &["Ready"],
            false,
        )])));
        let card = BoardCard {
            id: "card-mine".into(),
            title: "Card card-mine".into(),
            url: "https://github.com/acme/widgets/issues/7".into(),
            assignee: "Code".into(),
            status: "Ready".into(),
        };
        let err = provider.claim(&repo_board(), &card).unwrap_err();
        assert_eq!(err, "GitHub answered 502.");
        let labels = label_names(&provider.call.0.issues.lock().unwrap()[0]);
        assert_eq!(labels, vec!["Ready".to_string()]);
        assert_eq!(
            provider.call.0.calls.lock().unwrap().clone(),
            vec![
                "GET /repos/acme/widgets/issues/7".to_string(),
                format!(
                    "PUT /repos/acme/widgets/issues/7/labels {}",
                    json!({ "labels": ["Ready", "In Progress"] })
                ),
                "GET /repos/acme/widgets/issues?state=open&per_page=100&page=1".to_string(),
                "GET /repos/acme/widgets/issues/7".to_string(),
                format!(
                    "PUT /repos/acme/widgets/issues/7/labels {}",
                    json!({ "labels": ["Ready"] })
                ),
            ]
        );
    }

    #[test]
    fn a_failed_write_is_the_github_error() {
        struct Boom;
        impl GithubCall for Boom {
            fn call(&self, _req: &GhCall) -> Result<Value, String> {
                Err("GitHub answered 500.".into())
            }
        }
        let card = BoardCard {
            id: "card-mine".into(),
            title: "Card card-mine".into(),
            url: "https://github.com/acme/widgets/issues/7".into(),
            assignee: "Code".into(),
            status: "Ready".into(),
        };
        let err = GithubBoard::new(Boom)
            .write_status(&repo_board(), &card, &BoardState::InProgress, None)
            .unwrap_err();
        assert_eq!(err, "GitHub answered 500.");
    }

    struct ProjectItem {
        id: &'static str,
        login: &'static str,
        labels: &'static [&'static str],
        status: String,
        text: String,
        draft: bool,
    }

    struct ProjectHub {
        items: Mutex<Vec<ProjectItem>>,
        log: Mutex<Vec<String>>,
        reads: Mutex<u32>,
    }

    impl ProjectHub {
        fn project_json(&self) -> Value {
            let items = self.items.lock().unwrap();
            json!({
                "data": {
                    "repositoryOwner": {
                        "projectV2": {
                            "id": "PVT_acme",
                            "items": {
                                "nodes": items.iter().map(project_node).collect::<Vec<_>>()
                            },
                            "fields": {
                                "nodes": [
                                    {
                                        "id": "F_STATUS",
                                        "name": "Status",
                                        "options": [
                                            { "id": "OPT_READY", "name": "Ready" },
                                            { "id": "OPT_IN", "name": "In Progress" },
                                            { "id": "OPT_DONE", "name": "Done" },
                                            { "id": "OPT_BLOCKED", "name": "Blocked" }
                                        ]
                                    },
                                    { "id": "F_PR", "name": "PR" }
                                ]
                            }
                        }
                    }
                }
            })
        }
    }

    fn project_node(item: &ProjectItem) -> Value {
        let content = if item.draft {
            json!({ "__typename": "DraftIssue", "title": "Draft" })
        } else {
            json!({
                "__typename": "Issue",
                "number": 7,
                "title": format!("Card {}", item.id),
                "url": "https://github.com/acme/widgets/issues/7",
                "assignees": { "nodes": if item.login.is_empty() { Vec::<Value>::new() } else { vec![json!({"login": item.login})] } },
                "labels": { "nodes": item.labels.iter().map(|name| json!({"name": name})).collect::<Vec<_>>() }
            })
        };
        json!({
            "id": item.id,
            "content": content,
            "fieldValues": {
                "nodes": [{
                    "name": item.status,
                    "field": { "name": "Status" }
                }]
            }
        })
    }

    impl GithubCall for ProjectHub {
        fn call(&self, req: &GhCall) -> Result<Value, String> {
            let body = req.body.clone().unwrap_or(Value::Null);
            let query = body.get("query").and_then(Value::as_str).unwrap_or("");
            if query.starts_with("query") {
                assert_eq!(body["variables"]["login"], "acme");
                assert_eq!(body["variables"]["number"], 4);
                *self.reads.lock().unwrap() += 1;
                return Ok(self.project_json());
            }
            let input = body
                .pointer("/variables/input")
                .cloned()
                .ok_or("missing input")?;
            assert_eq!(input["projectId"], "PVT_acme");
            assert_eq!(
                input["fieldId"],
                json!(if input["value"].get("text").is_some() {
                    "F_PR"
                } else {
                    "F_STATUS"
                })
            );
            let item_id = input["itemId"].as_str().unwrap_or("").to_string();
            if let Some(text) = input["value"].get("text").and_then(Value::as_str) {
                self.log
                    .lock()
                    .unwrap()
                    .push(format!("text {item_id} {text}"));
                self.items
                    .lock()
                    .unwrap()
                    .iter_mut()
                    .find(|item| item.id == item_id)
                    .unwrap()
                    .text = text.to_string();
            } else {
                let option = input["value"]["singleSelectOptionId"]
                    .as_str()
                    .unwrap_or("");
                let status = match option {
                    "OPT_READY" => "Ready",
                    "OPT_IN" => "In Progress",
                    "OPT_DONE" => "Done",
                    "OPT_BLOCKED" => "Blocked",
                    other => return Err(format!("unknown option {other}")),
                };
                self.log
                    .lock()
                    .unwrap()
                    .push(format!("status {item_id} {option}"));
                self.items
                    .lock()
                    .unwrap()
                    .iter_mut()
                    .find(|item| item.id == item_id)
                    .unwrap()
                    .status = status.to_string();
            }
            Ok(json!({
                "data": { "updateProjectV2ItemFieldValue": { "projectV2Item": { "id": item_id } } }
            }))
        }
    }

    #[test]
    fn a_project_passes_the_same_contract_by_label() {
        let hub = ProjectHub {
            items: Mutex::new(vec![
                ProjectItem {
                    id: "card-mine",
                    login: "",
                    labels: &["Code"],
                    status: "Ready".into(),
                    text: String::new(),
                    draft: false,
                },
                ProjectItem {
                    id: "card-other",
                    login: "someone",
                    labels: &["bug"],
                    status: "Ready".into(),
                    text: String::new(),
                    draft: false,
                },
                ProjectItem {
                    id: "card-draft",
                    login: "",
                    labels: &[],
                    status: String::new(),
                    text: String::new(),
                    draft: true,
                },
            ]),
            log: Mutex::new(Vec::new()),
            reads: Mutex::new(0),
        };
        let board = ProjectBoard::github("proj-1", "project:acme/4", "Code");
        assert_eq!(board.provider, "github");
        assert_eq!(board.assignee_kind, "assignee");
        let provider = GithubBoard::new(hub);
        exercise_contract(&provider, &board).unwrap();
        assert_eq!(*provider.call.reads.lock().unwrap(), 10);
        assert_eq!(
            provider.call.log.lock().unwrap().as_slice(),
            [
                "status card-mine OPT_IN",
                "status card-mine OPT_IN",
                "text card-mine https://example.com/pr/1",
                "status card-mine OPT_DONE",
                "text card-mine https://example.com/pr/1\nshipped",
                "status card-mine OPT_BLOCKED",
                "text card-mine needs a decision",
                "status card-mine OPT_READY",
            ]
        );
        let items = provider.call.items.lock().unwrap();
        assert_eq!(items[0].status, "Ready");
        assert_eq!(items[0].text, "needs a decision");
        assert_eq!(items[1].status, "Ready");
        assert_eq!(items[1].text, "");
        assert_eq!(items[2].status, "");
    }

    struct Queue {
        answers: Mutex<VecDeque<Result<Value, String>>>,
        calls: Mutex<Vec<GhCall>>,
    }

    impl GithubCall for Queue {
        fn call(&self, req: &GhCall) -> Result<Value, String> {
            self.calls.lock().unwrap().push(req.clone());
            self.answers
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or(Err("no scripted github answer".into()))
        }
    }

    #[test]
    fn listing_boards_filters_repos_and_projects_and_an_empty_query_does_not_call() {
        let repos = json!([
            { "full_name": "acme/widgets" },
            { "full_name": "acme/other" }
        ]);
        let projects = json!({
            "data": {
                "viewer": {
                    "login": "octo",
                    "projectsV2": {
                        "nodes": [
                            { "number": 4, "title": "Widget lane" },
                            { "number": 5, "title": "Notes" }
                        ]
                    }
                }
            }
        });
        let queue = Queue {
            answers: Mutex::new(VecDeque::from([Ok(repos), Ok(projects)])),
            calls: Mutex::new(Vec::new()),
        };
        let provider = GithubBoard::new(queue);
        assert!(provider.list_boards(" ").unwrap().is_empty());
        assert!(provider.call.calls.lock().unwrap().is_empty());
        let hits = provider.list_boards("Wid").unwrap();
        assert_eq!(
            hits,
            vec![
                BoardHit {
                    id: "acme/widgets".into(),
                    title: "acme/widgets".into()
                },
                BoardHit {
                    id: "project:octo/4".into(),
                    title: "Widget lane".into()
                },
            ]
        );
        let calls = provider.call.calls.lock().unwrap();
        assert_eq!(calls[0].method, "GET");
        assert_eq!(calls[0].path, "/user/repos?per_page=50&sort=updated");
        assert_eq!(calls[1].method, "POST");
        assert_eq!(calls[1].path, "/graphql");
        assert_eq!(calls[1].body.as_ref().unwrap()["variables"]["q"], "Wid");
    }

    #[test]
    fn delivery_is_the_poll_and_the_adapter_does_not_approve() {
        assert_eq!(DELIVERY, "poll");
        let src = include_str!("board_github.rs");
        for parts in [["Perm", "Mode"], ["Approve", "Always"]] {
            let needle: String = parts.into_iter().collect();
            assert!(!src.contains(&needle), "{needle} is in the github adapter");
        }
        assert!(src.contains("signed inbox posts"));
        assert!(src.contains("api.github.com"));
    }

    #[test]
    fn a_bad_board_id_is_refused() {
        let board = ProjectBoard::github("proj-1", "https://evil.example/x", "Code");
        let err = GithubBoard::new(IssueHub::new(vec![]))
            .list_mine(&board)
            .unwrap_err();
        assert_eq!(err, BAD_BOARD);
    }

    fn temp_dir(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "grokhub-board-github-{name}-{}-{}",
            std::process::id(),
            grokhub_core::now_ms()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        use_vault_for(&dir, Arc::new(MemoryVault::default()));
        dir
    }

    fn mock(status: &str, body: &str) -> (String, std::thread::JoinHandle<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let status = status.to_string();
        let body = body.to_string();
        let handle = std::thread::spawn(move || {
            let (mut sock, _) = listener.accept().unwrap();
            let mut got = Vec::new();
            let mut byte = [0u8; 1];
            while !got.ends_with(b"\r\n\r\n") && sock.read(&mut byte).unwrap_or(0) == 1 {
                got.push(byte[0]);
            }
            let head = String::from_utf8_lossy(&got).to_string();
            let len = head.lines().find_map(|line| {
                line.to_ascii_lowercase()
                    .strip_prefix("content-length:")
                    .and_then(|value| value.trim().parse::<usize>().ok())
            });
            if let Some(len) = len {
                let mut rest = vec![0u8; len];
                let _ = sock.read_exact(&mut rest);
                got.extend_from_slice(&rest);
            }
            let reply = format!(
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = sock.write_all(reply.as_bytes());
            String::from_utf8_lossy(&got).to_string()
        });
        (format!("http://127.0.0.1:{port}"), handle)
    }

    #[test]
    fn a_live_call_sends_the_saved_token_only_to_api_github() {
        let dir = temp_dir("live");
        set_named_key(&dir, NamedKey::GithubToken, FAKE).unwrap();
        let err = call_at(
            &dir,
            "http://127.0.0.1:9",
            true,
            &GhCall {
                method: "GET",
                path: "/user".into(),
                body: None,
            },
        )
        .unwrap_err();
        assert_eq!(err, "GitHub calls stay on api.github.com.");
        assert!(!err.contains(FAKE));

        let (base, got) = mock("200 OK", r#"{"login":"octo"}"#);
        let value = call_at(
            &dir,
            &base,
            false,
            &GhCall {
                method: "GET",
                path: "/user".into(),
                body: None,
            },
        )
        .unwrap();
        assert_eq!(value["login"], "octo");
        let head = got.join().unwrap().to_ascii_lowercase();
        assert!(head.starts_with("get /user http/1.1\r\n"), "{head}");
        assert!(head.contains(&format!("authorization: bearer {FAKE}\r\n")));
        assert!(head.contains("accept: application/vnd.github+json\r\n"));

        let (base, got) = mock(
            "401 Unauthorized",
            &format!(r#"{{"message":"bad {FAKE}"}}"#),
        );
        let err = call_at(
            &dir,
            &base,
            false,
            &GhCall {
                method: "POST",
                path: "/graphql".into(),
                body: Some(json!({"query":"query { viewer { login } }"})),
            },
        )
        .unwrap_err();
        assert!(err.starts_with("GitHub answered 401."), "{err}");
        assert!(!err.contains(FAKE), "{err}");
        let posted = got.join().unwrap();
        assert!(
            posted
                .to_ascii_lowercase()
                .contains("post /graphql http/1.1\r\n"),
            "{posted}"
        );
        assert!(posted.contains("viewer"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_redirect_is_not_followed() {
        let dir = temp_dir("redirect");
        set_named_key(&dir, NamedKey::GithubToken, FAKE).unwrap();
        let (base, got) = mock("302 Found", r#"{"message":"elsewhere"}"#);
        let err = call_at(
            &dir,
            &base,
            false,
            &GhCall {
                method: "GET",
                path: "/user".into(),
                body: None,
            },
        )
        .unwrap_err();
        assert_eq!(err, "GitHub answered 302. elsewhere");
        let head = got.join().unwrap();
        assert!(head.to_ascii_lowercase().starts_with("get /user "));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
