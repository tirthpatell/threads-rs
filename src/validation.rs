use std::collections::HashSet;
use std::sync::LazyLock;

use regex::Regex;

use crate::constants::{
    MAX_ALT_TEXT_LENGTH, MAX_CAROUSEL_ITEMS, MAX_LINKS, MAX_POLL_OPTION_LENGTH,
    MAX_POSTS_PER_REQUEST, MAX_TEXT_ATTACHMENT_LENGTH, MAX_TEXT_ENTITIES, MAX_TEXT_LENGTH,
    MAX_TOPIC_TAG_LENGTH, MIN_CAROUSEL_ITEMS, MIN_SEARCH_TIMESTAMP,
};
use crate::error::new_validation_error;
use crate::types::{
    GifAttachment, PaginationOptions, PendingRepliesOptions, PollAttachment, PostsOptions,
    RepliesOptions, SearchOptions, TextAttachment, TextEntity,
};

/// Regex matching HTTP(S) URLs.
static URL_REGEX: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"https?://[^\s]+").unwrap());

/// Validate that an optional limit does not exceed `MAX_POSTS_PER_REQUEST`.
///
/// Works with any options type — just pass `opts.limit` directly.
pub fn validate_limit(limit: Option<usize>) -> crate::Result<()> {
    if let Some(limit) = limit {
        if limit > MAX_POSTS_PER_REQUEST {
            return Err(new_validation_error(
                400,
                &format!("limit {limit} exceeds maximum of {MAX_POSTS_PER_REQUEST}"),
                "limit too large",
                "limit",
            ));
        }
    }
    Ok(())
}

/// Validate that `text` does not exceed `MAX_TEXT_LENGTH` characters.
///
/// Per the API docs, an emoji counts as its UTF-8 bytes. Every other character,
/// such as CJK or accented Latin, counts as one.
pub fn validate_text_length(text: &str, field_name: &str) -> crate::Result<()> {
    let count = text_length_with_emoji_bytes(text);
    if count > MAX_TEXT_LENGTH {
        return Err(new_validation_error(
            400,
            &format!(
                "{field_name} exceeds maximum length of {MAX_TEXT_LENGTH} characters (got {count})"
            ),
            "text too long",
            field_name,
        ));
    }
    Ok(())
}

/// Count text length where an emoji counts as its UTF-8 bytes. Only the emoji
/// blocks are recognized, so the API can still refuse a text close to the limit.
fn text_length_with_emoji_bytes(text: &str) -> usize {
    text.chars()
        .map(|c| match c {
            '\u{1F000}'..='\u{1FAFF}' => c.len_utf8(),
            _ => 1,
        })
        .sum()
}

/// Validate that the combined unique link count from `text` and
/// `link_attachment_url` does not exceed `MAX_LINKS`.
pub fn validate_link_count(text: &str, link_attachment_url: &str) -> crate::Result<()> {
    // Punctuation after a URL in a text belongs to the sentence. The attached
    // link loses it too, so that a URL that ends in some still equals itself.
    let trim = |url: &'_ str| -> String {
        let url = url.trim();
        url.trim_end_matches([
            '.', ',', ';', ':', '!', '?', ')', ']', '}', '>', '\'', '"', '/',
        ])
        .to_owned()
    };
    let mut unique: HashSet<String> = HashSet::new();

    for m in URL_REGEX.find_iter(text) {
        unique.insert(trim(m.as_str()));
    }

    if !link_attachment_url.is_empty() {
        unique.insert(trim(link_attachment_url));
    }

    if unique.len() > MAX_LINKS {
        return Err(new_validation_error(
            400,
            &format!(
                "post contains {} unique links, maximum allowed is {MAX_LINKS}",
                unique.len()
            ),
            "too many links",
            "text",
        ));
    }
    Ok(())
}

/// Validate a text attachment: plaintext length and styling ranges.
pub fn validate_text_attachment(attachment: &TextAttachment) -> crate::Result<()> {
    let char_count = attachment.plaintext.chars().count();
    if char_count > MAX_TEXT_ATTACHMENT_LENGTH {
        return Err(new_validation_error(
            400,
            &format!(
                "text attachment plaintext exceeds maximum length of {MAX_TEXT_ATTACHMENT_LENGTH} characters (got {char_count})"
            ),
            "text attachment too long",
            "text_attachment.plaintext",
        ));
    }

    if let Some(ref styles) = attachment.text_with_styling_info {
        for (i, info) in styles.iter().enumerate() {
            let end = info.offset.saturating_add(info.length);
            if end > char_count {
                return Err(new_validation_error(
                    400,
                    &format!(
                        "text_with_styling_info[{i}] range ({offset}..{end}) exceeds plaintext length ({char_count})",
                        offset = info.offset,
                    ),
                    "styling range out of bounds",
                    "text_attachment.text_with_styling_info",
                ));
            }
        }
    }

    Ok(())
}

/// Validate text entities: at most `MAX_TEXT_ENTITIES`, each must be SPOILER
/// type, and offsets must be non-negative (enforced by `usize`).
pub fn validate_text_entities(
    entities: &[TextEntity],
    text_char_count: usize,
) -> crate::Result<()> {
    if entities.len() > MAX_TEXT_ENTITIES {
        return Err(new_validation_error(
            400,
            &format!(
                "too many text entities: got {}, maximum is {MAX_TEXT_ENTITIES}",
                entities.len()
            ),
            "too many text entities",
            "text_entities",
        ));
    }

    for (i, entity) in entities.iter().enumerate() {
        if !entity.entity_type.eq_ignore_ascii_case("SPOILER") {
            return Err(new_validation_error(
                400,
                &format!(
                    "text_entities[{i}] has unsupported entity_type '{}', only 'SPOILER' is allowed",
                    entity.entity_type,
                ),
                "invalid entity type",
                "text_entities",
            ));
        }

        if entity.length == 0 {
            return Err(new_validation_error(
                400,
                &format!("text_entities[{i}] has zero length"),
                "invalid entity length",
                "text_entities",
            ));
        }

        let end = entity.offset.saturating_add(entity.length);
        if end > text_char_count {
            return Err(new_validation_error(
                400,
                &format!(
                    "text_entities[{i}] range ({}..{end}) exceeds text length ({text_char_count})",
                    entity.offset,
                ),
                "entity range out of bounds",
                "text_entities",
            ));
        }
    }

    Ok(())
}

/// Validate a media URL: must be non-empty and start with `http://` or `https://`.
pub fn validate_media_url(url: &str, media_type: &str) -> crate::Result<()> {
    if url.is_empty() {
        return Err(new_validation_error(
            400,
            &format!("{media_type} URL is required"),
            "empty media url",
            &format!("{media_type}_url"),
        ));
    }

    if !url.starts_with("http://") && !url.starts_with("https://") {
        return Err(new_validation_error(
            400,
            &format!("{media_type} URL must start with http:// or https://"),
            "invalid media url scheme",
            &format!("{media_type}_url"),
        ));
    }

    Ok(())
}

/// Validate a topic tag: must be 1-50 characters and not contain periods (`.`) or ampersands (`&`).
pub fn validate_topic_tag(tag: &str) -> crate::Result<()> {
    let len = tag.chars().count();
    if len == 0 {
        return Err(new_validation_error(
            400,
            "topic tag must not be empty",
            "empty topic tag",
            "topic_tag",
        ));
    }
    if len > MAX_TOPIC_TAG_LENGTH {
        return Err(new_validation_error(
            400,
            &format!(
                "topic tag exceeds maximum length of {MAX_TOPIC_TAG_LENGTH} characters (got {len})"
            ),
            "topic tag too long",
            "topic_tag",
        ));
    }
    if tag.contains('.') {
        return Err(new_validation_error(
            400,
            "topic tag must not contain periods",
            "invalid character in topic tag",
            "topic_tag",
        ));
    }
    if tag.contains('&') {
        return Err(new_validation_error(
            400,
            "topic tag must not contain ampersands",
            "invalid character in topic tag",
            "topic_tag",
        ));
    }
    Ok(())
}

/// Validate country codes: each must be exactly 2 alphabetic ASCII characters.
pub fn validate_country_codes(codes: &[String]) -> crate::Result<()> {
    for (i, code) in codes.iter().enumerate() {
        if code.chars().count() != 2 {
            return Err(new_validation_error(
                400,
                &format!("allowlisted_country_codes[{i}] '{code}' must be exactly 2 characters"),
                "invalid country code length",
                "allowlisted_country_codes",
            ));
        }
        if !code.chars().all(|c| c.is_ascii_alphabetic()) {
            return Err(new_validation_error(
                400,
                &format!(
                    "allowlisted_country_codes[{i}] '{code}' must contain only alphabetic characters"
                ),
                "invalid country code characters",
                "allowlisted_country_codes",
            ));
        }
    }
    Ok(())
}

/// Validate carousel child count is between `MIN_CAROUSEL_ITEMS` and
/// `MAX_CAROUSEL_ITEMS` inclusive.
pub fn validate_carousel_children(count: usize) -> crate::Result<()> {
    if count < MIN_CAROUSEL_ITEMS {
        return Err(new_validation_error(
            400,
            &format!("carousel requires at least {MIN_CAROUSEL_ITEMS} items, got {count}"),
            "too few carousel items",
            "children",
        ));
    }
    if count > MAX_CAROUSEL_ITEMS {
        return Err(new_validation_error(
            400,
            &format!("carousel allows at most {MAX_CAROUSEL_ITEMS} items, got {count}"),
            "too many carousel items",
            "children",
        ));
    }
    Ok(())
}

/// Validate pagination options: limit must not exceed `MAX_POSTS_PER_REQUEST`,
/// and `before` and `after` cannot both be set.
pub fn validate_pagination_options(opts: &PaginationOptions) -> crate::Result<()> {
    if let Some(limit) = opts.limit {
        if limit > MAX_POSTS_PER_REQUEST {
            return Err(new_validation_error(
                400,
                &format!("limit {limit} exceeds maximum of {MAX_POSTS_PER_REQUEST}"),
                "limit too large",
                "limit",
            ));
        }
    }
    if opts.before.is_some() && opts.after.is_some() {
        return Err(new_validation_error(
            400,
            "before and after cursors cannot both be specified",
            "conflicting cursors",
            "before",
        ));
    }
    Ok(())
}

/// Validate replies options: limit and before/after exclusivity.
pub fn validate_replies_options(opts: &RepliesOptions) -> crate::Result<()> {
    if let Some(limit) = opts.limit {
        if limit > MAX_POSTS_PER_REQUEST {
            return Err(new_validation_error(
                400,
                &format!("limit {limit} exceeds maximum of {MAX_POSTS_PER_REQUEST}"),
                "limit too large",
                "limit",
            ));
        }
    }
    if opts.before.is_some() && opts.after.is_some() {
        return Err(new_validation_error(
            400,
            "before and after cursors cannot both be specified",
            "conflicting cursors",
            "before",
        ));
    }
    Ok(())
}

/// Validate pending replies options: limit and before/after exclusivity.
pub fn validate_pending_replies_options(opts: &PendingRepliesOptions) -> crate::Result<()> {
    if let Some(limit) = opts.limit {
        if limit > MAX_POSTS_PER_REQUEST {
            return Err(new_validation_error(
                400,
                &format!("limit {limit} exceeds maximum of {MAX_POSTS_PER_REQUEST}"),
                "limit too large",
                "limit",
            ));
        }
    }
    if opts.before.is_some() && opts.after.is_some() {
        return Err(new_validation_error(
            400,
            "before and after cursors cannot both be specified",
            "conflicting cursors",
            "before",
        ));
    }
    Ok(())
}

/// Validate search options: limit, since timestamp, since <= until ordering, and before/after exclusivity.
pub fn validate_search_options(opts: &SearchOptions) -> crate::Result<()> {
    if let Some(limit) = opts.limit {
        if limit > MAX_POSTS_PER_REQUEST {
            return Err(new_validation_error(
                400,
                &format!("limit {limit} exceeds maximum of {MAX_POSTS_PER_REQUEST}"),
                "limit too large",
                "limit",
            ));
        }
    }

    if opts.before.is_some() && opts.after.is_some() {
        return Err(new_validation_error(
            400,
            "before and after cursors cannot both be specified",
            "conflicting cursors",
            "before",
        ));
    }

    if let Some(since) = opts.since {
        if since < MIN_SEARCH_TIMESTAMP {
            return Err(new_validation_error(
                400,
                &format!(
                    "since timestamp {since} is before the minimum allowed ({MIN_SEARCH_TIMESTAMP})"
                ),
                "since timestamp too early",
                "since",
            ));
        }
    }

    if let (Some(since), Some(until)) = (opts.since, opts.until) {
        if since > until {
            return Err(new_validation_error(
                400,
                &format!("since ({since}) must be <= until ({until})"),
                "since after until",
                "since",
            ));
        }
    }

    Ok(())
}

/// Validate alt text length.
pub fn validate_alt_text(alt_text: &str) -> crate::Result<()> {
    if alt_text.is_empty() {
        return Ok(());
    }
    let count = alt_text.chars().count();
    if count > MAX_ALT_TEXT_LENGTH {
        return Err(new_validation_error(
            400,
            &format!(
                "alt text exceeds maximum length of {MAX_ALT_TEXT_LENGTH} characters (got {count})"
            ),
            "alt text too long",
            "alt_text",
        ));
    }
    Ok(())
}

/// Validate poll attachment options.
pub fn validate_poll_attachment(poll: &PollAttachment) -> crate::Result<()> {
    if poll.option_a.trim().is_empty() {
        return Err(new_validation_error(
            400,
            "poll option_a must not be empty or whitespace",
            "empty poll option",
            "poll_attachment.option_a",
        ));
    }
    if poll.option_b.trim().is_empty() {
        return Err(new_validation_error(
            400,
            "poll option_b must not be empty or whitespace",
            "empty poll option",
            "poll_attachment.option_b",
        ));
    }

    // option_d requires option_c
    if poll.option_d.is_some() && poll.option_c.is_none() {
        return Err(new_validation_error(
            400,
            "poll option_d requires option_c to be set",
            "option_d without option_c",
            "poll_attachment.option_d",
        ));
    }

    // Validate lengths
    if poll.option_a.chars().count() > MAX_POLL_OPTION_LENGTH {
        return Err(new_validation_error(
            400,
            &format!("poll option_a exceeds maximum length of {MAX_POLL_OPTION_LENGTH} characters"),
            "poll option too long",
            "poll_attachment.option_a",
        ));
    }
    if poll.option_b.chars().count() > MAX_POLL_OPTION_LENGTH {
        return Err(new_validation_error(
            400,
            &format!("poll option_b exceeds maximum length of {MAX_POLL_OPTION_LENGTH} characters"),
            "poll option too long",
            "poll_attachment.option_b",
        ));
    }
    if let Some(ref c) = poll.option_c {
        if c.chars().count() > MAX_POLL_OPTION_LENGTH {
            return Err(new_validation_error(
                400,
                &format!(
                    "poll option_c exceeds maximum length of {MAX_POLL_OPTION_LENGTH} characters"
                ),
                "poll option too long",
                "poll_attachment.option_c",
            ));
        }
    }
    if let Some(ref d) = poll.option_d {
        if d.chars().count() > MAX_POLL_OPTION_LENGTH {
            return Err(new_validation_error(
                400,
                &format!(
                    "poll option_d exceeds maximum length of {MAX_POLL_OPTION_LENGTH} characters"
                ),
                "poll option too long",
                "poll_attachment.option_d",
            ));
        }
    }

    Ok(())
}

/// Validate posts options: limit, since <= until ordering, and before/after exclusivity.
pub fn validate_posts_options(opts: &PostsOptions) -> crate::Result<()> {
    if let Some(limit) = opts.limit {
        if limit > MAX_POSTS_PER_REQUEST {
            return Err(new_validation_error(
                400,
                &format!("limit {limit} exceeds maximum of {MAX_POSTS_PER_REQUEST}"),
                "limit too large",
                "limit",
            ));
        }
    }

    if opts.before.is_some() && opts.after.is_some() {
        return Err(new_validation_error(
            400,
            "before and after cursors cannot both be specified",
            "conflicting cursors",
            "before",
        ));
    }

    if let (Some(since), Some(until)) = (opts.since, opts.until) {
        if since > until {
            return Err(new_validation_error(
                400,
                &format!("since ({since}) must be <= until ({until})"),
                "since after until",
                "since",
            ));
        }
    }

    Ok(())
}

/// Validate a GIF attachment: `gif_id` must be non-empty and `provider` must
/// be a known variant (enforced at the type level by `GifProvider`).
pub fn validate_gif_attachment(attachment: &GifAttachment) -> crate::Result<()> {
    if attachment.gif_id.is_empty() {
        return Err(new_validation_error(
            400,
            "gif_id is required",
            "empty gif_id",
            "gif_attachment.gif_id",
        ));
    }
    // `provider` is a `GifProvider` enum — only valid variants are representable,
    // so no runtime check is needed.
    Ok(())
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{GifProvider, PostsOptions, TextStylingInfo};

    // --- validate_text_length ---

    #[test]
    fn text_length_ok() {
        assert!(validate_text_length("hello", "text").is_ok());
    }

    #[test]
    fn text_length_exact_limit() {
        let s: String = "a".repeat(MAX_TEXT_LENGTH);
        assert!(validate_text_length(&s, "text").is_ok());
    }

    #[test]
    fn text_length_exceeds() {
        let s: String = "a".repeat(MAX_TEXT_LENGTH + 1);
        let err = validate_text_length(&s, "text").unwrap_err();
        assert!(err.is_validation());
    }

    #[test]
    fn text_length_unicode_emoji_counted_as_bytes() {
        // \u{1F600} is 4 UTF-8 bytes, so counts as 4 toward the limit.
        // 125 emojis = 500 byte-equivalents = exactly at the limit.
        let s: String = "\u{1F600}".repeat(125);
        assert!(validate_text_length(&s, "text").is_ok());

        // 126 emojis = 504 byte-equivalents > 500 limit.
        let s2: String = "\u{1F600}".repeat(126);
        assert!(validate_text_length(&s2, "text").is_err());
    }

    // --- validate_link_count ---

    #[test]
    fn link_count_ok() {
        assert!(validate_link_count("check https://a.com", "").is_ok());
    }

    #[test]
    fn link_count_with_attachment() {
        let text = "https://a.com https://b.com https://c.com https://d.com";
        assert!(validate_link_count(text, "https://e.com").is_ok());
    }

    #[test]
    fn link_count_exceeds() {
        let text = "https://a.com https://b.com https://c.com https://d.com https://e.com";
        let err = validate_link_count(text, "https://f.com").unwrap_err();
        assert!(err.is_validation());
    }

    #[test]
    fn link_count_deduplicates() {
        let text = "https://a.com https://a.com https://a.com";
        assert!(validate_link_count(text, "https://a.com").is_ok());
    }

    #[test]
    fn link_count_ignores_punctuation() {
        let text = "https://a.com https://a.com, https://a.com. https://a.com! (https://a.com) https://a.com? https://a.com/;";
        assert!(validate_link_count(text, "").is_ok());

        let wiki = "https://en.wikipedia.org/wiki/Go_(programming_language)";
        let text = format!("https://a.com https://b.com https://c.com https://d.com {wiki}");
        assert!(validate_link_count(&text, wiki).is_ok());
        let middle = "https://example.com/Rust_(language)_x";
        let text = format!("https://a.com https://b.com https://c.com https://d.com {middle}");
        assert!(validate_link_count(&text, middle).is_ok());
    }

    // --- validate_text_attachment ---

    #[test]
    fn text_attachment_ok() {
        let att = TextAttachment {
            plaintext: "hello world".into(),
            link_attachment_url: None,
            text_with_styling_info: None,
        };
        assert!(validate_text_attachment(&att).is_ok());
    }

    #[test]
    fn text_attachment_too_long() {
        let att = TextAttachment {
            plaintext: "x".repeat(MAX_TEXT_ATTACHMENT_LENGTH + 1),
            link_attachment_url: None,
            text_with_styling_info: None,
        };
        assert!(validate_text_attachment(&att).is_err());
    }

    #[test]
    fn text_attachment_styling_in_range() {
        let att = TextAttachment {
            plaintext: "hello".into(),
            link_attachment_url: None,
            text_with_styling_info: Some(vec![TextStylingInfo {
                offset: 0,
                length: 5,
                styling_info: vec!["BOLD".into()],
            }]),
        };
        assert!(validate_text_attachment(&att).is_ok());
    }

    #[test]
    fn text_attachment_styling_out_of_range() {
        let att = TextAttachment {
            plaintext: "hello".into(),
            link_attachment_url: None,
            text_with_styling_info: Some(vec![TextStylingInfo {
                offset: 3,
                length: 5,
                styling_info: vec!["BOLD".into()],
            }]),
        };
        assert!(validate_text_attachment(&att).is_err());
    }

    // --- validate_text_entities ---

    #[test]
    fn text_entities_ok() {
        let entities = vec![TextEntity {
            entity_type: "SPOILER".into(),
            offset: 0,
            length: 5,
        }];
        assert!(validate_text_entities(&entities, 100).is_ok());
    }

    #[test]
    fn text_entities_empty_ok() {
        assert!(validate_text_entities(&[], 0).is_ok());
    }

    #[test]
    fn text_entities_too_many() {
        let entities: Vec<TextEntity> = (0..MAX_TEXT_ENTITIES + 1)
            .map(|i| TextEntity {
                entity_type: "SPOILER".into(),
                offset: i,
                length: 1,
            })
            .collect();
        assert!(validate_text_entities(&entities, 100).is_err());
    }

    #[test]
    fn text_entities_wrong_type() {
        let entities = vec![TextEntity {
            entity_type: "LINK".into(),
            offset: 0,
            length: 5,
        }];
        assert!(validate_text_entities(&entities, 100).is_err());
    }

    #[test]
    fn text_entities_zero_length() {
        let entities = vec![TextEntity {
            entity_type: "SPOILER".into(),
            offset: 0,
            length: 0,
        }];
        assert!(validate_text_entities(&entities, 100).is_err());
    }

    #[test]
    fn text_entities_out_of_bounds() {
        let entities = vec![TextEntity {
            entity_type: "SPOILER".into(),
            offset: 8,
            length: 5,
        }];
        assert!(validate_text_entities(&entities, 10).is_err());
    }

    // --- validate_media_url ---

    #[test]
    fn media_url_ok_https() {
        assert!(validate_media_url("https://example.com/img.jpg", "image").is_ok());
    }

    #[test]
    fn media_url_ok_http() {
        assert!(validate_media_url("http://example.com/img.jpg", "image").is_ok());
    }

    #[test]
    fn media_url_empty() {
        assert!(validate_media_url("", "image").is_err());
    }

    #[test]
    fn media_url_bad_scheme() {
        assert!(validate_media_url("ftp://example.com/img.jpg", "image").is_err());
    }

    // --- validate_topic_tag ---

    #[test]
    fn topic_tag_ok() {
        assert!(validate_topic_tag("rustlang").is_ok());
    }

    #[test]
    fn topic_tag_period() {
        assert!(validate_topic_tag("rust.lang").is_err());
    }

    #[test]
    fn topic_tag_ampersand() {
        assert!(validate_topic_tag("rust&go").is_err());
    }

    #[test]
    fn topic_tag_empty() {
        assert!(validate_topic_tag("").is_err());
    }

    #[test]
    fn topic_tag_exact_max_length() {
        let tag = "a".repeat(MAX_TOPIC_TAG_LENGTH);
        assert!(validate_topic_tag(&tag).is_ok());
    }

    #[test]
    fn topic_tag_exceeds_max_length() {
        let tag = "a".repeat(MAX_TOPIC_TAG_LENGTH + 1);
        assert!(validate_topic_tag(&tag).is_err());
    }

    // --- validate_country_codes ---

    #[test]
    fn country_codes_ok() {
        let codes = vec!["US".into(), "GB".into(), "DE".into()];
        assert!(validate_country_codes(&codes).is_ok());
    }

    #[test]
    fn country_codes_wrong_length() {
        let codes = vec!["USA".into()];
        assert!(validate_country_codes(&codes).is_err());
    }

    #[test]
    fn country_codes_non_alpha() {
        let codes = vec!["U1".into()];
        assert!(validate_country_codes(&codes).is_err());
    }

    #[test]
    fn country_codes_empty_list() {
        assert!(validate_country_codes(&[]).is_ok());
    }

    // --- validate_carousel_children ---

    #[test]
    fn carousel_ok() {
        assert!(validate_carousel_children(5).is_ok());
    }

    #[test]
    fn carousel_min_boundary() {
        assert!(validate_carousel_children(MIN_CAROUSEL_ITEMS).is_ok());
    }

    #[test]
    fn carousel_max_boundary() {
        assert!(validate_carousel_children(MAX_CAROUSEL_ITEMS).is_ok());
    }

    #[test]
    fn carousel_too_few() {
        assert!(validate_carousel_children(1).is_err());
    }

    #[test]
    fn carousel_too_many() {
        assert!(validate_carousel_children(MAX_CAROUSEL_ITEMS + 1).is_err());
    }

    // --- validate_pagination_options ---

    #[test]
    fn pagination_ok() {
        let opts = PaginationOptions {
            limit: Some(50),
            ..Default::default()
        };
        assert!(validate_pagination_options(&opts).is_ok());
    }

    #[test]
    fn pagination_no_limit() {
        let opts = PaginationOptions::default();
        assert!(validate_pagination_options(&opts).is_ok());
    }

    #[test]
    fn pagination_exceeds() {
        let opts = PaginationOptions {
            limit: Some(MAX_POSTS_PER_REQUEST + 1),
            ..Default::default()
        };
        assert!(validate_pagination_options(&opts).is_err());
    }

    // --- validate_search_options ---

    #[test]
    fn search_ok() {
        let opts = SearchOptions {
            limit: Some(25),
            since: Some(MIN_SEARCH_TIMESTAMP + 100),
            ..Default::default()
        };
        assert!(validate_search_options(&opts).is_ok());
    }

    #[test]
    fn search_limit_exceeds() {
        let opts = SearchOptions {
            limit: Some(MAX_POSTS_PER_REQUEST + 1),
            ..Default::default()
        };
        assert!(validate_search_options(&opts).is_err());
    }

    #[test]
    fn search_since_too_early() {
        let opts = SearchOptions {
            since: Some(MIN_SEARCH_TIMESTAMP - 1),
            ..Default::default()
        };
        assert!(validate_search_options(&opts).is_err());
    }

    #[test]
    fn search_since_exact_boundary() {
        let opts = SearchOptions {
            since: Some(MIN_SEARCH_TIMESTAMP),
            ..Default::default()
        };
        assert!(validate_search_options(&opts).is_ok());
    }

    #[test]
    fn search_defaults_ok() {
        let opts = SearchOptions::default();
        assert!(validate_search_options(&opts).is_ok());
    }

    // --- validate_gif_attachment ---

    #[test]
    fn gif_attachment_ok() {
        let att = GifAttachment {
            gif_id: "abc123".into(),
            provider: GifProvider::Giphy,
        };
        assert!(validate_gif_attachment(&att).is_ok());
    }

    #[test]
    fn gif_attachment_tenor_ok() {
        let att = GifAttachment {
            gif_id: "xyz".into(),
            provider: GifProvider::Tenor,
        };
        assert!(validate_gif_attachment(&att).is_ok());
    }

    #[test]
    fn gif_attachment_empty_id() {
        let att = GifAttachment {
            gif_id: "".into(),
            provider: GifProvider::Giphy,
        };
        assert!(validate_gif_attachment(&att).is_err());
    }

    // --- validate_alt_text ---

    #[test]
    fn alt_text_ok() {
        assert!(validate_alt_text("A nice photo").is_ok());
    }

    #[test]
    fn alt_text_empty_ok() {
        assert!(validate_alt_text("").is_ok());
    }

    #[test]
    fn alt_text_exact_limit() {
        let s: String = "a".repeat(MAX_ALT_TEXT_LENGTH);
        assert!(validate_alt_text(&s).is_ok());
    }

    #[test]
    fn alt_text_exceeds() {
        let s: String = "a".repeat(MAX_ALT_TEXT_LENGTH + 1);
        assert!(validate_alt_text(&s).is_err());
    }

    // --- validate_poll_attachment ---

    #[test]
    fn poll_ok_two_options() {
        let poll = PollAttachment {
            option_a: "Yes".into(),
            option_b: "No".into(),
            option_c: None,
            option_d: None,
        };
        assert!(validate_poll_attachment(&poll).is_ok());
    }

    #[test]
    fn poll_ok_four_options() {
        let poll = PollAttachment {
            option_a: "A".into(),
            option_b: "B".into(),
            option_c: Some("C".into()),
            option_d: Some("D".into()),
        };
        assert!(validate_poll_attachment(&poll).is_ok());
    }

    #[test]
    fn poll_empty_option_a() {
        let poll = PollAttachment {
            option_a: "".into(),
            option_b: "No".into(),
            option_c: None,
            option_d: None,
        };
        assert!(validate_poll_attachment(&poll).is_err());
    }

    #[test]
    fn poll_whitespace_option_b() {
        let poll = PollAttachment {
            option_a: "Yes".into(),
            option_b: "   ".into(),
            option_c: None,
            option_d: None,
        };
        assert!(validate_poll_attachment(&poll).is_err());
    }

    #[test]
    fn poll_d_without_c() {
        let poll = PollAttachment {
            option_a: "Yes".into(),
            option_b: "No".into(),
            option_c: None,
            option_d: Some("D".into()),
        };
        assert!(validate_poll_attachment(&poll).is_err());
    }

    #[test]
    fn poll_option_too_long() {
        let poll = PollAttachment {
            option_a: "a".repeat(MAX_POLL_OPTION_LENGTH + 1),
            option_b: "No".into(),
            option_c: None,
            option_d: None,
        };
        assert!(validate_poll_attachment(&poll).is_err());
    }

    // --- validate_search_options since <= until ---

    #[test]
    fn search_since_after_until() {
        let opts = SearchOptions {
            since: Some(MIN_SEARCH_TIMESTAMP + 200),
            until: Some(MIN_SEARCH_TIMESTAMP + 100),
            ..Default::default()
        };
        assert!(validate_search_options(&opts).is_err());
    }

    #[test]
    fn search_since_equals_until() {
        let opts = SearchOptions {
            since: Some(MIN_SEARCH_TIMESTAMP + 100),
            until: Some(MIN_SEARCH_TIMESTAMP + 100),
            ..Default::default()
        };
        assert!(validate_search_options(&opts).is_ok());
    }

    // --- validate_posts_options ---

    #[test]
    fn posts_options_ok() {
        let opts = PostsOptions {
            limit: Some(50),
            ..Default::default()
        };
        assert!(validate_posts_options(&opts).is_ok());
    }

    #[test]
    fn posts_options_limit_exceeds() {
        let opts = PostsOptions {
            limit: Some(MAX_POSTS_PER_REQUEST + 1),
            ..Default::default()
        };
        assert!(validate_posts_options(&opts).is_err());
    }

    #[test]
    fn posts_options_since_after_until() {
        let opts = PostsOptions {
            since: Some(2000),
            until: Some(1000),
            ..Default::default()
        };
        assert!(validate_posts_options(&opts).is_err());
    }

    #[test]
    fn posts_options_since_equals_until() {
        let opts = PostsOptions {
            since: Some(1000),
            until: Some(1000),
            ..Default::default()
        };
        assert!(validate_posts_options(&opts).is_ok());
    }

    // --- before/after mutual exclusivity ---

    #[test]
    fn pagination_before_and_after_rejected() {
        let opts = PaginationOptions {
            before: Some("abc".into()),
            after: Some("def".into()),
            ..Default::default()
        };
        assert!(validate_pagination_options(&opts).is_err());
    }

    #[test]
    fn posts_before_and_after_rejected() {
        let opts = PostsOptions {
            before: Some("abc".into()),
            after: Some("def".into()),
            ..Default::default()
        };
        assert!(validate_posts_options(&opts).is_err());
    }

    #[test]
    fn search_before_and_after_rejected() {
        let opts = SearchOptions {
            before: Some("abc".into()),
            after: Some("def".into()),
            ..Default::default()
        };
        assert!(validate_search_options(&opts).is_err());
    }

    // --- text_length_with_emoji_bytes ---

    #[test]
    fn text_length_ascii_only() {
        assert_eq!(text_length_with_emoji_bytes("hello"), 5);
    }

    #[test]
    fn text_length_emoji_counts_as_bytes() {
        // Single emoji \u{1F600} is 4 UTF-8 bytes
        assert_eq!(text_length_with_emoji_bytes("\u{1F600}"), 4);
    }

    #[test]
    fn text_length_other_scripts_count_once() {
        assert_eq!(text_length_with_emoji_bytes("héllo 漢字 𠮷"), 10);
        assert!(validate_text_length(&"字".repeat(MAX_TEXT_LENGTH), "text").is_ok());
    }

    #[test]
    fn text_length_mixed() {
        // "hi" (2) + emoji (4) = 6
        assert_eq!(text_length_with_emoji_bytes("hi\u{1F600}"), 6);
    }
}
