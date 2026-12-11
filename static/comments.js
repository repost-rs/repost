(() => {
  "use strict";

  const maxLength = 1000;
  const dates = new Intl.DateTimeFormat(undefined, { dateStyle: "medium", timeStyle: "short" });
  let panelCount = 0;

  function element(tag, className, text) {
    const node = document.createElement(tag);
    if (className) node.className = className;
    if (text != null) node.textContent = text;
    return node;
  }

  function button(label, onClick, className = "button") {
    const node = element("button", className, label);
    node.type = "button";
    if (onClick) node.addEventListener("click", onClick);
    return node;
  }

  function alert() {
    const node = element("p", "comments-message comments-error");
    node.setAttribute("role", "alert");
    return node;
  }

  function panel({ slug, me, acceptingComments, api, signIn, notify }) {
    const endpoint = `/api/posts/${encodeURIComponent(slug)}/comments`;
    const key = `discussion-${++panelCount}`;
    const section = element("section", "comments");
    const title = element("h2", "comments-title", "Discussion");
    title.id = key;
    title.tabIndex = -1;
    section.setAttribute("aria-labelledby", key);
    section.append(title);

    const status = element("p", "comments-message muted", "Loading comments…");
    status.setAttribute("role", "status");
    const loadError = alert();
    const list = element("ol", "comments-list");
    list.setAttribute("role", "list");
    list.setAttribute("aria-label", "Comments, newest first");
    const more = button("Load older comments", () => void load(true));
    more.hidden = true;
    const visible = new Set();
    const deleted = new Set();
    const closed = element("p", "muted", "This discussion is closed to new comments.");
    let composer;
    let beginReply;
    let updateComposer;
    let accepting = acceptingComments;
    let nextBefore = null;
    let loading = false;
    let loaded = false;

    function setAccepting(value) {
      accepting = value;
      closed.hidden = value;
      if (composer) composer.hidden = !value;
      for (const action of list.querySelectorAll(".comments-reply")) action.hidden = !value;
    }

    function showEmptyIfNeeded() {
      if (loaded && visible.size === 0 && nextBefore === null) status.textContent = "No comments yet.";
    }

    function insert({ id, author, body, created_at, can_delete, reply_to }) {
      if (visible.has(id) || deleted.has(id)) return;
      const row = element("li", "comments-card");
      row.dataset.commentId = id;
      row.tabIndex = -1;
      const authorLink = element("a", "handle comments-author", `@${author}`);
      authorLink.href = `/u/${encodeURIComponent(author)}`;
      authorLink.dataset.route = "";
      const meta = element("div", "comments-meta");
      meta.append(authorLink);
      const date = new Date(created_at * 1000);
      if (!Number.isNaN(date.getTime())) {
        const time = element("time", "muted", dates.format(date));
        time.dateTime = date.toISOString();
        meta.append(time);
      }
      row.append(meta);
      if (reply_to) {
        const context = element("p", "comments-context muted");
        context.dataset.replyTo = reply_to.id;
        if (reply_to.author && !deleted.has(reply_to.id)) {
          context.textContent = `In reply to @${reply_to.author}`;
          if (reply_to.excerpt) context.append(element("q", "comments-excerpt", reply_to.excerpt));
        } else {
          context.textContent = "In reply to a deleted comment";
        }
        row.append(context);
      }
      row.append(element("p", "comments-body", body));
      const actions = element("div", "comments-actions");
      if (me) {
        const reply = button("Reply", () => beginReply(id, author), "button quiet comments-reply");
        reply.setAttribute("aria-label", `Reply to comment by @${author}`);
        reply.hidden = !accepting;
        actions.append(reply);
      }
      if (me || can_delete) row.append(actions);
      if (can_delete) {
        const error = alert();
        const remove = button("Delete", async () => {
          if (!row.isConnected || remove.getAttribute("aria-disabled") === "true"
            || !window.confirm("Delete this comment? This can’t be undone.")) return;
          error.textContent = "";
          remove.setAttribute("aria-disabled", "true");
          remove.textContent = "Deleting…";
          remove.setAttribute("aria-label", `Deleting comment by @${author}`);
          try {
            await api(`${endpoint}/${id}`, "DELETE");
            if (!row.isConnected) return;
            // A GET already in flight may still return this comment.
            deleted.add(id);
            visible.delete(id);
            for (const context of list.querySelectorAll(`[data-reply-to="${id}"]`)) {
              context.textContent = "In reply to a deleted comment";
            }
            updateComposer?.();
            const focusTarget = row.nextElementSibling || row.previousElementSibling || title;
            const hadFocus = row.contains(document.activeElement);
            row.remove();
            if (hadFocus) focusTarget.focus();
            if (!loading) showEmptyIfNeeded();
            notify("Comment deleted.");
          } catch (failure) {
            if (!row.isConnected) return;
            error.textContent = failure?.message || "Couldn’t delete the comment.";
          } finally {
            if (row.isConnected) {
              remove.removeAttribute("aria-disabled");
              remove.textContent = "Delete";
              remove.setAttribute("aria-label", `Delete comment by @${author}`);
            }
          }
        }, "button quiet");
        remove.setAttribute("aria-label", `Delete comment by @${author}`);
        actions.append(remove);
        row.append(error);
      }

      // Insert without rebuilding existing rows (the user may be focused on one).
      let previous = list.lastElementChild;
      while (previous && Number(previous.dataset.commentId) < id) previous = previous.previousElementSibling;
      if (previous) previous.after(row);
      else list.prepend(row);
      visible.add(id);
      return row;
    }

    async function load(fromButton = false) {
      if (loading || !section.isConnected || (loaded && nextBefore === null)) return;
      loading = true;
      const older = nextBefore !== null;
      status.textContent = older ? "Loading older comments…" : "Loading comments…";
      loadError.textContent = "";
      list.setAttribute("aria-busy", "true");
      more.setAttribute("aria-disabled", "true");
      let failed = false;
      let firstAdded;
      try {
        const page = await api(older ? `${endpoint}?before=${nextBefore}` : endpoint);
        if (!section.isConnected) return;
        for (const comment of page.comments) {
          const row = insert(comment);
          if (row && (!firstAdded || comment.id > Number(firstAdded.dataset.commentId))) firstAdded = row;
        }
        setAccepting(page.accepting_comments);
        nextBefore = page.next_before;
        loaded = true;
        status.textContent = older && !firstAdded ? "No more comments on this page." : "";
        showEmptyIfNeeded();
      } catch (failure) {
        if (!section.isConnected) return;
        failed = true;
        status.textContent = "";
        loadError.textContent = failure?.message || "Couldn’t load comments.";
      } finally {
        loading = false;
        if (section.isConnected) {
          list.removeAttribute("aria-busy");
          more.removeAttribute("aria-disabled");
          const showMore = failed || nextBefore !== null;
          if (fromButton && !failed && document.activeElement === more && (firstAdded || !showMore)) {
            (firstAdded || title).focus();
          }
          more.textContent = failed ? "Retry loading comments" : "Load older comments";
          more.hidden = !showMore;
        }
      }
    }

    if (me) {
      const form = element("form", "comments-form");
      composer = form;
      form.noValidate = true;
      const field = element("label", "field");
      const label = element("span", "", "Write a comment");
      const input = element("textarea");
      input.name = "body";
      input.rows = 3;
      input.required = true;
      input.maxLength = maxLength;
      const limit = element("p", "hint", "0 / 1,000 characters");
      limit.id = `${key}-limit`;
      const error = alert();
      error.id = `${key}-error`;
      input.setAttribute("aria-describedby", `${limit.id} ${error.id}`);
      const submit = button("Post comment", null, "button primary");
      submit.type = "submit";
      const cancel = button("Cancel reply", () => {
        if (posting) return;
        setReply(null);
        input.focus();
      }, "button quiet");
      const actions = element("div", "comments-actions");
      actions.append(submit, cancel);
      field.append(label, input);
      form.append(field, limit, error, actions);
      let replyTo = null;
      let posting = false;
      updateComposer = () => {
        const unavailable = replyTo && deleted.has(replyTo.id);
        label.textContent = unavailable ? "Reply to a deleted comment" : replyTo
          ? `Write a reply to @${replyTo.author}` : "Write a comment";
        submit.textContent = posting ? "Posting…" : replyTo ? "Post reply" : "Post comment";
        submit.disabled = Boolean(unavailable) && !posting;
        cancel.hidden = replyTo === null;
      };
      function setReply(target) {
        replyTo = target;
        input.removeAttribute("aria-invalid");
        error.textContent = "";
        updateComposer();
      }
      beginReply = (id, author) => {
        if (!accepting || posting || deleted.has(id)) return;
        setReply({ id, author });
        input.focus();
      };
      updateComposer();
      function updateCount() {
        limit.textContent = `${input.value.length.toLocaleString()} / 1,000 characters`;
      }
      input.addEventListener("input", () => {
        updateCount();
        input.removeAttribute("aria-invalid");
        error.textContent = "";
      });
      form.addEventListener("submit", async (event) => {
        event.preventDefault();
        if (posting || !accepting || submit.disabled || !section.isConnected) return;
        const body = input.value.trim();
        if (!body || input.value.length > maxLength) {
          error.textContent = body ? "Write no more than 1,000 characters." : "Write a comment before posting.";
          input.setAttribute("aria-invalid", "true");
          input.focus();
          return;
        }
        posting = true;
        error.textContent = "";
        input.removeAttribute("aria-invalid");
        input.readOnly = true;
        submit.setAttribute("aria-disabled", "true");
        cancel.setAttribute("aria-disabled", "true");
        updateComposer();
        const payload = replyTo ? { body, reply_to_id: replyTo.id } : { body };
        try {
          const comment = await api(endpoint, "POST", payload);
          if (!section.isConnected) return;
          const row = insert(comment);
          if (loaded && !loading) status.textContent = "";
          input.value = "";
          updateCount();
          if (replyTo && form.contains(document.activeElement) && row) row.focus();
          else if (document.activeElement === submit || document.activeElement === cancel) input.focus();
          notify(replyTo ? "Reply posted." : "Comment posted.");
          setReply(null);
        } catch (failure) {
          if (!section.isConnected) return;
          error.textContent = failure?.message || "Couldn’t post your comment. Try again.";
        } finally {
          posting = false;
          if (section.isConnected) {
            input.readOnly = false;
            submit.removeAttribute("aria-disabled");
            cancel.removeAttribute("aria-disabled");
            updateComposer();
          }
        }
      });
      section.append(form);
    } else {
      const invitation = element("div", "comments-invitation");
      composer = invitation;
      invitation.append(element("p", "muted", "Sign in to join the discussion."),
        button("Sign in", () => signIn()));
      section.append(invitation);
    }

    section.append(closed, status, loadError, list, more);
    setAccepting(acceptingComments);
    // The router attaches the returned page after its async render resolves.
    setTimeout(() => void load(), 0);
    return section;
  }

  window.RepostComments = { panel };
})();
