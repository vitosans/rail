//! What the hosted classifier receives, as one text. The docs repeat each paragraph word for word,
//! and `outbound_payload_keys_match_the_documented_list` checks the paragraphs against the request
//! that the client sends and against the docs.

/// The disclosure, one paragraph per entry, in reading order.
pub const PARAGRAPHS: [&str; 7] = [
    "TypeSafe runs the hosted classifier at api.typesafe.ai. Your API key goes there with the key check and with each classification request. Classification sends mail for the selected accounts directly to TypeSafe.",
    "The hosted classifier receives up to 24 messages per conversation, in order, including your own sent replies. Each carries a timestamp, sent/received direction, From, To and Cc addresses (up to 20 each for To and Cc), subject and snippet (up to 512 bytes each), and up to 2,048 bytes of plain text. This includes other people's addresses.",
    "It also receives your account address, the model name, a request format version, conversation completeness, split questions and any extra mail-evidence question. Attachments, HTML markup, raw headers and Bcc are excluded. Excerpts can include quoted or forwarded content.",
    "TypeSafe says it does not train the hosted classifier on inputs or outputs. It publishes no fixed retention period for standard usage. Rail cannot control what TypeSafe retains.",
    "Privacy policy: https://typesafe.ai/legal/privacy-policy",
    "Data use and retention: https://help.typesafe.ai/articles/5974925716",
    "A request is at most 60 KiB. Its conversation part is at most 24 KiB.",
];
