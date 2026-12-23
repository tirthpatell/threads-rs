use crate::client::Client;
use crate::types::ids::{PostId, UserId};
use crate::types::pagination::{PostsOptions, RepliesOptions};
use crate::types::post::{Post, PostsResponse, RepliesResponse};
use crate::types::search::SearchOptions;

// ---------------------------------------------------------------------------
// Helper: extract next cursor from a Paging struct
// ---------------------------------------------------------------------------

fn next_cursor(paging: &crate::types::pagination::Paging) -> Option<String> {
    let cursor = paging.cursors.as_ref().and_then(|c| c.after.clone());
    [cursor, paging.after.clone()]
        .into_iter()
        .flatten()
        .find(|cursor| !cursor.is_empty())
}

// ---------------------------------------------------------------------------
// PostIterator
// ---------------------------------------------------------------------------

/// Iterator for paginating through a user's posts.
pub struct PostIterator<'a> {
    client: &'a Client,
    user_id: UserId,
    options: PostsOptions,
    cursor: Option<String>,
    done: bool,
    collected: Vec<Post>,
}

impl<'a> PostIterator<'a> {
    /// Create a new post iterator.
    pub fn new(client: &'a Client, user_id: UserId, options: Option<PostsOptions>) -> Self {
        Self {
            client,
            user_id,
            options: options.unwrap_or_default(),
            cursor: None,
            done: false,
            collected: Vec::new(),
        }
    }

    /// Fetch the next page. Returns `None` when exhausted.
    pub async fn next(&mut self) -> crate::Result<Option<PostsResponse>> {
        if self.done {
            return Ok(None);
        }

        let mut opts = self.options.clone();
        if let Some(ref c) = self.cursor {
            opts.after = Some(c.clone());
            opts.before = None; // The API refuses both
        }

        let resp = self
            .client
            .get_user_posts(&self.user_id, Some(&opts))
            .await?;

        let next = next_cursor(&resp.paging);
        self.done = next.is_none() || next == opts.after;
        self.cursor = next;

        if resp.data.is_empty() {
            self.done = true;
            return Ok(None);
        }

        Ok(Some(resp))
    }

    /// Returns `true` if there are more pages.
    pub fn has_next(&self) -> bool {
        !self.done
    }

    /// Reset to the first page.
    pub fn reset(&mut self) {
        self.cursor = None;
        self.done = false;
        self.collected.clear();
    }

    /// Collect all remaining pages into a single `Vec<Post>`. If a page fails,
    /// call it again to continue from there: the pages before it are kept.
    pub async fn collect_all(&mut self) -> crate::Result<Vec<Post>> {
        while self.has_next() {
            if let Some(resp) = self.next().await? {
                self.collected.extend(resp.data);
            }
        }
        Ok(std::mem::take(&mut self.collected))
    }
}

// ---------------------------------------------------------------------------
// ReplyIterator
// ---------------------------------------------------------------------------

/// Iterator for paginating through replies to a post.
pub struct ReplyIterator<'a> {
    client: &'a Client,
    post_id: PostId,
    options: RepliesOptions,
    cursor: Option<String>,
    done: bool,
    collected: Vec<Post>,
}

impl<'a> ReplyIterator<'a> {
    /// Create a new reply iterator.
    pub fn new(client: &'a Client, post_id: PostId, options: Option<RepliesOptions>) -> Self {
        Self {
            client,
            post_id,
            options: options.unwrap_or_default(),
            cursor: None,
            done: false,
            collected: Vec::new(),
        }
    }

    /// Fetch the next page. Returns `None` when exhausted.
    pub async fn next(&mut self) -> crate::Result<Option<RepliesResponse>> {
        if self.done {
            return Ok(None);
        }

        let mut opts = self.options.clone();
        if let Some(ref c) = self.cursor {
            opts.after = Some(c.clone());
            opts.before = None; // The API refuses both
        }

        let resp = self.client.get_replies(&self.post_id, Some(&opts)).await?;

        let next = next_cursor(&resp.paging);
        self.done = next.is_none() || next == opts.after;
        self.cursor = next;

        if resp.data.is_empty() {
            self.done = true;
            return Ok(None);
        }

        Ok(Some(resp))
    }

    /// Returns `true` if there are more pages.
    pub fn has_next(&self) -> bool {
        !self.done
    }

    /// Reset to the first page.
    pub fn reset(&mut self) {
        self.cursor = None;
        self.done = false;
        self.collected.clear();
    }

    /// Collect all remaining pages into a single `Vec<Post>`. If a page fails,
    /// call it again to continue from there: the pages before it are kept.
    pub async fn collect_all(&mut self) -> crate::Result<Vec<Post>> {
        while self.has_next() {
            if let Some(resp) = self.next().await? {
                self.collected.extend(resp.data);
            }
        }
        Ok(std::mem::take(&mut self.collected))
    }
}

// ---------------------------------------------------------------------------
// SearchIterator
// ---------------------------------------------------------------------------

/// Iterator for paginating through search results.
pub struct SearchIterator<'a> {
    client: &'a Client,
    query: String,
    options: SearchOptions,
    cursor: Option<String>,
    done: bool,
    collected: Vec<Post>,
}

impl<'a> SearchIterator<'a> {
    /// Create a new search iterator.
    pub fn new(
        client: &'a Client,
        query: impl Into<String>,
        options: Option<SearchOptions>,
    ) -> Self {
        Self {
            client,
            query: query.into(),
            options: options.unwrap_or_default(),
            cursor: None,
            done: false,
            collected: Vec::new(),
        }
    }

    /// Fetch the next page. Returns `None` when exhausted.
    pub async fn next(&mut self) -> crate::Result<Option<PostsResponse>> {
        if self.done {
            return Ok(None);
        }

        let mut opts = self.options.clone();
        if let Some(ref c) = self.cursor {
            opts.after = Some(c.clone());
            opts.before = None; // The API refuses both
        }

        let resp = self.client.keyword_search(&self.query, Some(&opts)).await?;

        let next = next_cursor(&resp.paging);
        self.done = next.is_none() || next == opts.after;
        self.cursor = next;

        if resp.data.is_empty() {
            self.done = true;
            return Ok(None);
        }

        Ok(Some(resp))
    }

    /// Returns `true` if there are more pages.
    pub fn has_next(&self) -> bool {
        !self.done
    }

    /// Reset to the first page.
    pub fn reset(&mut self) {
        self.cursor = None;
        self.done = false;
        self.collected.clear();
    }

    /// Collect all remaining pages into a single `Vec<Post>`. If a page fails,
    /// call it again to continue from there: the pages before it are kept.
    pub async fn collect_all(&mut self) -> crate::Result<Vec<Post>> {
        while self.has_next() {
            if let Some(resp) = self.next().await? {
                self.collected.extend(resp.data);
            }
        }
        Ok(std::mem::take(&mut self.collected))
    }
}
