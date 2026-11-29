//! Lexical and adjacent-word predicates for local mail evidence.

use super::{NEGATION, PROMOTION, PROSPECTIVE, PUBLICATION, RESOLVED, SIMULATION};

pub(super) fn modifier(previous: &str, word: &str, next: &str) -> u8 {
    match word {
        "newsletter" | "digest" | "roundup" | "webinar" | "recap" | "postmortem"
        | "retrospective" | "workshop" | "tutorial" | "handbook" | "article" | "guide"
        | "playbook" | "highlights" | "documentation" | "course" | "lesson" | "lessons"
        | "conference" | "summary" | "glossary" | "training" => PUBLICATION,
        "how" if matches!(previous, "see" | "learn" | "explore") || next == "to" => PUBLICATION,
        "last" if matches!(next, "week" | "month" | "year" | "quarter") => PUBLICATION,
        "offer" | "offers" | "coupon" | "discount" | "promotion" | "sale" => PROMOTION,
        "resolved" | "restored" | "recovered" | "healthy" | "cancelled" | "canceled" | "voided"
        | "withdrawn" | "cleared" | "fixed" | "succeeded" | "successful" => RESOLVED,
        "drill" | "simulation" | "simulated" | "exercise" | "demo" | "sample" | "hypothetical"
        | "mock" | "fictional" | "demonstration" => SIMULATION,
        "test" if matches!(next, "alert" | "incident" | "notification" | "only") => SIMULATION,
        "if" | "when" | "would" | "planned" | "upcoming" | "scheduled" | "potential"
        | "preventing" | "prevention" => PROSPECTIVE,
        "no" | "never" | "without" | "void" | "unpaid" | "denied" => NEGATION,
        "not" if !matches!(next, "responding" | "available" | "reachable" | "working") => NEGATION,
        "0" | "zero" if matches!(next, "incidents" | "errors" | "outages" | "failures") => NEGATION,
        other if other.ends_with("n't") || other.ends_with("n’t") => NEGATION,
        _ => 0,
    }
}

pub(super) fn symptom(previous: &str, word: &str) -> bool {
    matches!(
        word,
        "outage"
            | "down"
            | "offline"
            | "unavailable"
            | "unreachable"
            | "unresponsive"
            | "unhealthy"
            | "overloaded"
            | "blocked"
            | "rejecting"
            | "refused"
            | "firing"
            | "5xx"
            | "failing"
            | "failed"
            | "failures"
            | "failure"
            | "error"
            | "errors"
            | "erroring"
            | "timeouts"
            | "timeout"
            | "degraded"
            | "degradation"
            | "disruption"
            | "saturated"
            | "stalled"
            | "stopped"
            | "exceeded"
            | "breached"
            | "broken"
            | "crashing"
    ) || (word == "out" && matches!(previous, "timed" | "timing"))
        || (previous == "not"
            && matches!(word, "responding" | "available" | "reachable" | "working"))
        || (matches!(previous, "http" | "status" | "returning")
            && word.len() == 3
            && word.starts_with('5')
            && word.bytes().all(|b| b.is_ascii_digit()))
}

// A topical noun such as "outage" supplies a symptom but says nothing about when it happened.
pub(super) fn current(previous: &str, word: &str, next: &str, symptom: bool) -> bool {
    (symptom
        && matches!(
            previous,
            "is" | "are"
                | "has"
                | "have"
                | "remains"
                | "currently"
                | "still"
                | "went"
                | "http"
                | "returning"
        ))
        || matches!(
            word,
            "now"
                | "currently"
                | "ongoing"
                | "immediately"
                | "urgently"
                | "firing"
                | "paged"
                | "paging"
                | "p1"
                | "sev1"
                | "sev2"
                | "cannot"
        )
        || (word == "out" && matches!(previous, "timed" | "timing"))
        || (matches!(previous, "is" | "are") && incident_in_progress(word, next))
}

fn incident_in_progress(word: &str, next: &str) -> bool {
    match word {
        "investigating" | "mitigating" | "restoring" | "triaging" | "repairing" | "responding"
        | "escalating" => true,
        "receiving" | "experiencing" | "reporting" | "seeing" | "encountering" | "returning"
        | "observing" => matches!(
            next,
            "errors"
                | "timeouts"
                | "failures"
                | "elevated"
                | "degraded"
                | "intermittent"
                | "disruption"
                | "latency"
        ),
        _ => false,
    }
}

pub(super) fn system(word: &str) -> bool {
    matches!(
        word,
        "production"
            | "prod"
            | "system"
            | "systems"
            | "service"
            | "services"
            | "endpoint"
            | "api"
            | "database"
            | "cluster"
            | "server"
            | "servers"
            | "gateway"
            | "pipeline"
            | "deployment"
            | "queue"
            | "checkout"
            | "platform"
            | "worker"
            | "workers"
            | "host"
            | "replica"
            | "backlog"
    )
}

pub(super) fn impact(word: &str) -> bool {
    matches!(
        word,
        "user"
            | "customer"
            | "users"
            | "customers"
            | "requests"
            | "traffic"
            | "transactions"
            | "jobs"
            | "replication"
            | "latency"
    )
}

pub(super) fn response(previous: &str, word: &str) -> bool {
    matches!(
        word,
        "incident"
            | "alert"
            | "alarm"
            | "page"
            | "paging"
            | "pager"
            | "urgent"
            | "urgently"
            | "critical"
            | "triage"
            | "investigate"
            | "escalation"
            | "escalated"
            | "intervention"
            | "intervene"
            | "paged"
            | "sev"
            | "p1"
            | "sev1"
            | "sev2"
    ) || (previous == "on" && word == "call")
}

pub(super) fn blocked_impact<'a>(mut words: impl Iterator<Item = &'a str>) -> bool {
    matches!(
        words.next(),
        Some(
            "requests"
                | "transactions"
                | "orders"
                | "jobs"
                | "shipments"
                | "messages"
                | "customers"
                | "users"
        )
    ) && matches!(
        (words.next(), words.next()),
        (
            Some("can"),
            Some(
                "complete"
                    | "finish"
                    | "leave"
                    | "reach"
                    | "connect"
                    | "access"
                    | "ship"
                    | "run"
                    | "proceed"
                    | "arrive"
                    | "start"
                    | "send"
            )
        )
    )
}
