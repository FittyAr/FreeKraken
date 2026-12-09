//! Seguimiento de los PRs propios (para avisar de checks fallidos, revisiones
//! y comentarios nuevos) y filtros de las listas de PRs e issues.

use serde::{Deserialize, Serialize};

use crate::{CheckStatus, Issue, PullRequest, PullRequestDetail, Review, ReviewVerdict};

/// Lo que se recuerda de un PR propio entre dos consultas.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Watched {
    pub detail: PullRequestDetail,
    pub reviews: Vec<Review>,
}

/// Algo nuevo en un PR propio.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WatchEvent {
    /// Checks que pasaron a fallar.
    ChecksFailed {
        number: u64,
        title: String,
        checks: Vec<String>,
    },
    /// Revisión nueva de otra persona.
    Reviewed {
        number: u64,
        title: String,
        author: String,
        verdict: ReviewVerdict,
    },
    /// Comentario nuevo de otra persona.
    Commented {
        number: u64,
        title: String,
        author: String,
        body: String,
    },
}

impl WatchEvent {
    pub fn number(&self) -> u64 {
        match self {
            WatchEvent::ChecksFailed { number, .. }
            | WatchEvent::Reviewed { number, .. }
            | WatchEvent::Commented { number, .. } => *number,
        }
    }
}

/// Novedades de `next` respecto de `prev`. Sin estado anterior no hay
/// novedades: la primera consulta solo sirve de referencia, para no avisar
/// de todo lo que ya existía. Lo que hace uno mismo (`is_me`) no se avisa.
pub fn watch_events(
    prev: Option<&Watched>,
    next: &Watched,
    is_me: impl Fn(&str) -> bool,
) -> Vec<WatchEvent> {
    let Some(prev) = prev else {
        return Vec::new();
    };
    let pr = &next.detail.pr;
    let mine = |author: &str| is_me(author);
    let mut events = Vec::new();

    let was_failing = |name: &str| {
        prev.detail
            .checks
            .iter()
            .any(|c| c.name == name && c.status == CheckStatus::Failure)
    };
    // Un commit nuevo reinicia los checks: lo que falla de nuevo se avisa.
    let same_commit = prev.detail.head_sha == next.detail.head_sha;
    let failed: Vec<String> = next
        .detail
        .checks
        .iter()
        .filter(|c| c.status == CheckStatus::Failure && !(same_commit && was_failing(&c.name)))
        .map(|c| c.name.clone())
        .collect();
    if !failed.is_empty() {
        events.push(WatchEvent::ChecksFailed {
            number: pr.number,
            title: pr.title.clone(),
            checks: failed,
        });
    }

    for review in &next.reviews {
        if mine(&review.author) || prev.reviews.contains(review) {
            continue;
        }
        events.push(WatchEvent::Reviewed {
            number: pr.number,
            title: pr.title.clone(),
            author: review.author.clone(),
            verdict: review.verdict,
        });
    }

    let seen = |c: &crate::Comment| {
        prev.detail
            .comments
            .iter()
            .any(|p| p.author == c.author && p.created == c.created && p.body == c.body)
    };
    for comment in &next.detail.comments {
        if mine(&comment.author) || seen(comment) {
            continue;
        }
        events.push(WatchEvent::Commented {
            number: pr.number,
            title: pr.title.clone(),
            author: comment.author.clone(),
            body: comment.body.clone(),
        });
    }
    events
}

/// Filtro de las listas de PRs e issues: texto libre (título o número) y,
/// opcionalmente, `autor:` y `revisor:` (también `author:` y `reviewer:`).
/// El valor `@yo` (o `@me`) es la cuenta conectada.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PullFilter {
    pub text: String,
    pub author: Option<String>,
    pub reviewer: Option<String>,
}

impl PullFilter {
    pub fn parse(input: &str, me: Option<&str>) -> Self {
        let mut filter = PullFilter::default();
        let mut words = Vec::new();
        let who = |value: &str| -> String {
            let value = value.trim_start_matches('@');
            match (value.to_lowercase().as_str(), me) {
                ("yo" | "me", Some(me)) => me.to_lowercase(),
                (other, _) => other.to_owned(),
            }
        };
        for word in input.split_whitespace() {
            let lower = word.to_lowercase();
            if let Some((key, value)) = lower.split_once(':')
                && !value.is_empty()
            {
                match key {
                    "autor" | "author" => {
                        filter.author = Some(who(value));
                        continue;
                    }
                    "revisor" | "reviewer" => {
                        filter.reviewer = Some(who(value));
                        continue;
                    }
                    _ => {}
                }
            }
            words.push(lower);
        }
        filter.text = words.join(" ");
        filter
    }

    pub fn is_empty(&self) -> bool {
        self.text.is_empty() && self.author.is_none() && self.reviewer.is_none()
    }

    fn matches_text(&self, title: &str, number: u64) -> bool {
        self.text.is_empty()
            || title.to_lowercase().contains(&self.text)
            || number.to_string() == self.text.trim_start_matches('#')
    }

    fn matches_author(&self, author: &str) -> bool {
        self.author
            .as_deref()
            .is_none_or(|a| author.to_lowercase().contains(a))
    }

    pub fn matches_pull(&self, pr: &PullRequest) -> bool {
        self.matches_text(&pr.title, pr.number)
            && self.matches_author(&pr.author)
            && self.reviewer.as_deref().is_none_or(|r| {
                pr.reviewers
                    .iter()
                    .any(|name| name.to_lowercase().contains(r))
            })
    }

    /// Las issues no tienen revisores: con `revisor:` no pasa ninguna.
    pub fn matches_issue(&self, issue: &Issue) -> bool {
        self.reviewer.is_none()
            && self.matches_text(&issue.title, issue.number)
            && self.matches_author(&issue.author)
    }
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;
    use crate::{CheckRun, Comment, IssueState, PrState};

    fn pull(number: u64, author: &str, reviewers: &[&str]) -> PullRequest {
        PullRequest {
            number,
            title: format!("Cambio {number}"),
            body: String::new(),
            state: PrState::Open,
            draft: false,
            author: author.to_owned(),
            source_branch: "rama".into(),
            target_branch: "main".into(),
            from_fork: false,
            source_clone_url: None,
            web_url: String::new(),
            updated: 0,
            labels: Vec::new(),
            reviewers: reviewers.iter().map(|r| (*r).to_owned()).collect(),
            assignees: Vec::new(),
            author_avatar: None,
        }
    }

    fn watched(sha: &str, checks: &[(&str, CheckStatus)]) -> Watched {
        Watched {
            detail: PullRequestDetail {
                pr: pull(4, "yo", &[]),
                comments: Vec::new(),
                checks: checks
                    .iter()
                    .map(|(name, status)| CheckRun {
                        name: (*name).to_owned(),
                        status: *status,
                        url: None,
                        id: None,
                    })
                    .collect(),
                head_sha: Some(sha.to_owned()),
            },
            reviews: Vec::new(),
        }
    }

    fn yo(author: &str) -> bool {
        author.eq_ignore_ascii_case("yo")
    }

    fn comment(author: &str, created: i64) -> Comment {
        Comment {
            author: author.to_owned(),
            body: "hola".into(),
            created,
            author_avatar: None,
        }
    }

    #[test]
    fn the_first_look_is_only_a_baseline() {
        let next = watched("a", &[("ci", CheckStatus::Failure)]);
        assert_eq!(watch_events(None, &next, yo), []);
    }

    #[test]
    fn checks_that_start_failing_are_reported_once() {
        let prev = watched("a", &[("ci", CheckStatus::Pending)]);
        let next = watched(
            "a",
            &[("ci", CheckStatus::Failure), ("lint", CheckStatus::Success)],
        );
        assert_eq!(
            watch_events(Some(&prev), &next, yo),
            [WatchEvent::ChecksFailed {
                number: 4,
                title: "Cambio 4".into(),
                checks: vec!["ci".into()],
            }]
        );
        // Sigue fallando en el mismo commit: nada nuevo.
        assert_eq!(watch_events(Some(&next), &next, yo), []);
        // Falla otra vez tras un commit nuevo: se avisa.
        let again = watched("b", &[("ci", CheckStatus::Failure)]);
        assert_eq!(watch_events(Some(&next), &again, yo).len(), 1);
    }

    #[test]
    fn new_reviews_and_comments_from_others() {
        let prev = watched("a", &[]);
        let mut next = prev.clone();
        let review = |author: &str, verdict| Review {
            author: author.to_owned(),
            verdict,
            body: String::new(),
            submitted: 10,
            author_avatar: None,
        };
        next.reviews = vec![
            review("ana", ReviewVerdict::Approve),
            review("YO", ReviewVerdict::Comment),
        ];
        next.detail.comments = vec![comment("bruno", 5), comment("yo", 6)];
        let events = watch_events(Some(&prev), &next, yo);
        assert_eq!(
            events,
            [
                WatchEvent::Reviewed {
                    number: 4,
                    title: "Cambio 4".into(),
                    author: "ana".into(),
                    verdict: ReviewVerdict::Approve,
                },
                WatchEvent::Commented {
                    number: 4,
                    title: "Cambio 4".into(),
                    author: "bruno".into(),
                    body: "hola".into(),
                },
            ]
        );
        assert_eq!(events[1].number(), 4);
        // Ya vistos: nada.
        assert_eq!(watch_events(Some(&next), &next, yo), []);
    }

    #[test]
    fn filters_by_text_author_and_reviewer() {
        let prs = [
            pull(1, "ana", &["bruno"]),
            pull(2, "bruno", &["yo"]),
            pull(3, "Yo", &[]),
        ];
        let numbers = |filter: &PullFilter| -> Vec<u64> {
            prs.iter()
                .filter(|p| filter.matches_pull(p))
                .map(|p| p.number)
                .collect()
        };
        let me = Some("yo");
        assert_eq!(numbers(&PullFilter::parse("", me)), [1, 2, 3]);
        assert_eq!(numbers(&PullFilter::parse("autor:ana", me)), [1]);
        assert_eq!(numbers(&PullFilter::parse("author:@me", me)), [3]);
        assert_eq!(numbers(&PullFilter::parse("revisor:@yo", me)), [2]);
        assert_eq!(numbers(&PullFilter::parse("reviewer:bru cambio", me)), [1]);
        assert_eq!(numbers(&PullFilter::parse("#2", me)), [2]);
        let filter = PullFilter::parse("Autor:ANA  texto", None);
        assert_eq!(filter.author.as_deref(), Some("ana"));
        assert_eq!(filter.text, "texto");
        // Una palabra con dos puntos que no es filtro queda como texto.
        assert_eq!(PullFilter::parse("fix:", None).text, "fix:");

        let issue = Issue {
            key: None,
            number: 9,
            title: "Falla".into(),
            body: String::new(),
            state: IssueState::Open,
            author: "ana".into(),
            labels: Vec::new(),
            web_url: String::new(),
            updated: 0,
            author_avatar: None,
            assignees: Vec::new(),
        };
        assert!(PullFilter::parse("autor:ana", me).matches_issue(&issue));
        assert!(!PullFilter::parse("revisor:ana", me).matches_issue(&issue));
    }
}
