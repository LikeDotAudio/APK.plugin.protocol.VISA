// Part of the APK.audio project — http://APK.audio — made by Anthony Kuzub
// MIT Licence. Free, for everyone, for ever. Full text in LICENSE at the root.
//! What can be known about an instrument that never answers a query: its
//! gateway's word, and the presence half of the document that word yields.
//!
//! Shared with the heartbeat (`visa::heartbeat::daemon`), which holds declared
//! instruments to the same evidence between passes.

/// What can be known, NOW, about an instrument that never answers a query.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum DeclaredPresence {
    /// Its gateway answered its bus-find page and listed this address.
    Listed,
    /// Its gateway answered its bus-find page, and this address was not listed.
    ///
    /// THIS IS THE BEST EVIDENCE THERE IS for a listen-only unit, and it is
    /// weaker than an answer. The HP 3235 takes commands and replies to none, so
    /// it does not answer the gateway's find either and is never listed. That
    /// the gateway in front of it is alive is all anything can observe; it is
    /// published as present on that evidence, and says so in `evidence`.
    GatewayOnly,
    /// Its sheet says it is always on (`declared.always_on`) — owner,
    /// 2026-11-04, for the HP 3235 router. Nothing is asked: present on the
    /// sheet's word, and the document says so (`always_on`).
    AlwaysOn,
    /// No gateway answered (or the resource is not behind one, so there is no
    /// one to ask). Not present.
    Absent,
}

impl DeclaredPresence {
    pub(crate) fn is_present(self) -> bool {
        !matches!(self, DeclaredPresence::Absent)
    }

    pub(crate) fn describe(self) -> &'static str {
        match self {
            DeclaredPresence::Listed => "listed on its gateway's bus find",
            DeclaredPresence::GatewayOnly => "gateway present now (a listen-only unit is never listed)",
            DeclaredPresence::AlwaysOn => "always on — its sheet says so; never asked",
            DeclaredPresence::Absent => "its gateway did not answer — unreachable",
        }
    }
}

/// Judge a declared resource against this pass's gateway listings (host ->
/// `Some(bus find)` for a gateway, `None` for a host that is not one).
pub(crate) fn declared_presence(
    resource: &str,
    listings: &std::collections::HashMap<String, Option<Vec<String>>>,
) -> DeclaredPresence {
    let Some((host, device)) = apkaudio_visa::scanner::gpib_behind_gateway(resource) else {
        return DeclaredPresence::Absent;
    };
    match listings.get(&host) {
        Some(Some(listed)) if listed.iter().any(|l| l.eq_ignore_ascii_case(&device)) => {
            DeclaredPresence::Listed
        }
        Some(Some(_)) => DeclaredPresence::GatewayOnly,
        _ => DeclaredPresence::Absent,
    }
}

/// The presence half of a declared instrument's document.
///
/// Present: connected/reachable 1, `verified_at` now, and the evidence named.
/// Absent: connected/reachable 0, status `unreachable`, no `verified_at` — an
/// empty value is dropped by `device_doc`, so the key is absent.
pub(crate) fn declared_fields(presence: DeclaredPresence, now: u64) -> Vec<(&'static str, String)> {
    if presence.is_present() {
        let fields = vec![
            ("status", "declared".to_string()),
            ("connected", "1".to_string()),
            ("reachable", "1".to_string()),
            ("evidence", presence.describe().to_string()),
            (apkaudio_bench::device_doc::VERIFIED_AT, now.to_string()),
            ("last_online", apkaudio_contracts::presence::ONLINE_NOW.to_string()),
            ("online_since", now.to_string()),
            // Kept on the document either way, so a box that stops being
            // declared always on stops saying it.
            (crate::visa::ALWAYS_ON_FIELD,
             if presence == DeclaredPresence::AlwaysOn { "1" } else { "" }.to_string()),
        ];
        fields
    } else {
        vec![
            ("status", "unreachable".to_string()),
            ("connected", "0".to_string()),
            ("reachable", "0".to_string()),
            ("evidence", presence.describe().to_string()),
            (apkaudio_bench::device_doc::VERIFIED_AT, String::new()),
            ("last_online", String::new()),
            ("online_since", String::new()),
            (crate::visa::ALWAYS_ON_FIELD, String::new()),
        ]
    }
}

/// The presence half of a document for something NOT verified: a GPIB listener
/// that never answered `*IDN?` (status `listed`), or a talking model a person
/// declared that has not answered (status `declared`).
///
/// KINDA, NOT ONLINE. Being listed on a gateway's bus find says SOMETHING
/// holds that address; it is not the instrument saying who it is. Owner,
/// 2026-11-05: the 66000A slot he had pulled still read Online. So: connected
/// 0, `reachable` only while listed, no `verified_at` — and with no proof of
/// its own the document goes when the listing goes (`settle` wipes what was
/// not re-published and is not fresh).
pub(crate) fn unverified_fields(status: &str, listed: bool, evidence: &str) -> Vec<(&'static str, String)> {
    vec![
        ("status", status.to_string()),
        ("connected", "0".to_string()),
        ("reachable", if listed { "1" } else { "0" }.to_string()),
        ("evidence", evidence.to_string()),
        (apkaudio_bench::device_doc::VERIFIED_AT, String::new()),
        ("last_online", String::new()),
        ("online_since", String::new()),
        (crate::visa::ALWAYS_ON_FIELD, String::new()),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn listings(gateway_up: bool) -> HashMap<String, Option<Vec<String>>> {
        let mut m = HashMap::new();
        m.insert("44.44.44.222".to_string(),
                 gateway_up.then(|| vec!["gpib7,5".to_string(), "gpib7,6".to_string()]));
        m
    }

    #[test]
    fn a_declared_instrument_is_present_only_while_its_gateway_is() {
        let r3235 = "TCPIP::44.44.44.222::gpib7,10::INSTR";
        assert_eq!(declared_presence(r3235, &listings(true)), DeclaredPresence::GatewayOnly);
        assert_eq!(declared_presence("TCPIP::44.44.44.222::gpib7,5::INSTR", &listings(true)),
                   DeclaredPresence::Listed);
        assert_eq!(declared_presence(r3235, &listings(false)), DeclaredPresence::Absent);
        // Nobody asked about that host this pass: not present.
        assert_eq!(declared_presence(r3235, &HashMap::new()), DeclaredPresence::Absent);
        // Not behind a gateway: there is nothing to ask.
        assert_eq!(declared_presence("TCPIP::44.44.44.9::INSTR", &listings(true)),
                   DeclaredPresence::Absent);
    }

    #[test]
    fn a_declared_document_says_what_the_gateway_said() {
        let now = 1_700_000_000;
        let field = |f: &[(&str, String)], k: &str| f.iter().find(|(key, _)| *key == k).map(|(_, v)| v.clone());
        let up = declared_fields(DeclaredPresence::GatewayOnly, now);
        assert_eq!(field(&up, "connected").as_deref(), Some("1"));
        assert_eq!(field(&up, "verified_at"), Some(now.to_string()));
        let always = declared_fields(DeclaredPresence::AlwaysOn, now);
        assert_eq!(field(&always, "connected").as_deref(), Some("1"));
        assert_eq!(field(&always, "always_on").as_deref(), Some("1"));
        assert_eq!(field(&up, "always_on").as_deref(), Some(""), "only the sheet's word makes it always on");
        let down = declared_fields(DeclaredPresence::Absent, now);
        assert_eq!(field(&down, "connected").as_deref(), Some("0"));
        assert_eq!(field(&down, "status").as_deref(), Some("unreachable"));
        // Through the store: an absent one carries no verification at all.
        let payload = apkaudio_bench::device_doc::put("test/declared/Dev0",
            apkaudio_bench::device_doc::from_pairs(down));
        let doc = apkaudio_bench::device_doc::parse(payload.as_bytes()).unwrap();
        assert!(!doc.contains_key("verified_at"));
        assert!(!apkaudio_bench::device_doc::is_fresh(&doc, now));
    }

    #[test]
    fn listed_and_silent_is_kinda_never_online() {
        let now = 1_700_000_000;
        let f = unverified_fields("listed", true, "listed on its gateway's bus; has not answered *IDN?");
        let field = |k: &str| f.iter().find(|(key, _)| *key == k).map(|(_, v)| v.clone());
        assert_eq!(field("status").as_deref(), Some("listed"));
        assert_eq!(field("connected").as_deref(), Some("0"), "a listing is not an answer");
        assert_eq!(field("reachable").as_deref(), Some("1"));
        let payload = apkaudio_bench::device_doc::put("test/listed/Dev0",
            apkaudio_bench::device_doc::from_pairs(f));
        let doc = apkaudio_bench::device_doc::parse(payload.as_bytes()).unwrap();
        assert!(!doc.contains_key("verified_at"), "no proof of its own");
        assert!(!apkaudio_bench::device_doc::is_fresh(&doc, now),
                "so settle wipes it the pass its listing goes");
    }
}
