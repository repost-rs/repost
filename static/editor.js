"use strict";

(() => {
  let sequence = 0;
  const number = new Intl.NumberFormat();
  const mediaTools = {
    image: {
      title: "Image URL",
      hint: "Paste a direct image URL or a public MEGA, Proton Drive, pCloud, Google Drive, or OneDrive link.",
      example: "https://i.imgur.com/example.jpg",
      accepts: (_url, media) => media?.type === "img" || (media?.type === "iframe" && media.cloud) || media?.type === "link",
      error: "Use a supported public file link or a direct HTTPS image URL from Imgur, Unsplash, or pCloud.",
    },
    video: {
      title: "Video URL",
      hint: "Paste a YouTube or Vimeo video URL, a direct video URL, or a supported public cloud file link.",
      example: "https://youtu.be/…",
      accepts: (_url, media) => ["iframe", "video", "link"].includes(media?.type),
      error: "Use YouTube, Vimeo, a public cloud file link, or a direct HTTPS video URL from Imgur or pCloud.",
    },
  };

  function element(tag, className, text) {
    const node = document.createElement(tag);
    if (className) node.className = className;
    if (text != null) node.textContent = text;
    return node;
  }

  function button(text, onClick, className = "button") {
    const node = element("button", className, text);
    node.type = "button";
    node.addEventListener("click", onClick);
    return node;
  }

  // renderBody(text, { embeds }) returns the post renderer's DOM nodes.
  // When embeds is false it must not create media nodes or start their requests.
  function create({ handle, renderBody, mediaURL, maxLength }) {
    const prefix = `repost-editor-${++sequence}`;
    const storageKey = handle ? `repost-draft:${handle}` : null;
    const hasLimit = Number.isInteger(maxLength) && maxLength > 0;
    const node = element("div", "editor");
    const writing = element("section", "editor-writing");
    const writingHead = element("div", "editor-head");
    const writingTitle = element("h2", "", "Draft");
    writingTitle.id = `${prefix}-writing`;
    writing.setAttribute("aria-labelledby", writingTitle.id);
    const field = element("div", "field");
    const body = element("textarea", "compose-body");
    body.id = `${prefix}-body`;
    body.name = "body";
    body.required = true;
    body.placeholder = "What’s worth passing on?";
    if (hasLimit) body.maxLength = maxLength;
    const bodyLabel = element("label", "visually-hidden", "Post");
    bodyLabel.htmlFor = body.id;
    const help = element("p", "editor-help hint", "Plain text · Paste links or add media by URL.");
    help.id = `${prefix}-help`;
    const count = element("span", "editor-count");
    count.id = `${prefix}-count`;
    body.setAttribute("aria-describedby", `${help.id} ${count.id}`);
    field.append(bodyLabel, body);

    const footer = element("div", "editor-footer");
    const draft = element("span", "hint editor-draft");
    draft.setAttribute("role", "status");
    footer.append(draft, count);

    const toolbar = element("div", "editor-tools");
    toolbar.setAttribute("role", "group");
    toolbar.setAttribute("aria-label", "Insert media");
    const panel = element("div", "editor-media-panel");
    panel.id = `${prefix}-media`;
    panel.hidden = true;
    const mediaField = element("div", "field");
    const mediaLabel = element("label");
    const urlInput = element("input");
    // No name: this temporary input is never included in the publish form.
    urlInput.id = `${prefix}-url`;
    mediaLabel.htmlFor = urlInput.id;
    urlInput.type = "text";
    urlInput.inputMode = "url";
    urlInput.spellcheck = false;
    urlInput.autocapitalize = "off";
    urlInput.autocomplete = "off";
    const mediaHint = element("span", "hint");
    mediaHint.id = `${prefix}-media-help`;
    const mediaError = element("p", "editor-media-error");
    mediaError.id = `${prefix}-media-error`;
    mediaError.setAttribute("role", "alert");
    urlInput.setAttribute("aria-describedby", `${mediaHint.id} ${mediaError.id}`);
    mediaField.append(mediaLabel, urlInput, mediaHint);
    const mediaActions = element("div", "editor-media-actions");
    const insert = button("Insert URL", insertMedia);
    const cancel = button("Cancel", () => closePanel(true), "button quiet");
    mediaActions.append(insert, cancel);
    panel.append(mediaField, mediaError, mediaActions);

    let mode;
    const toggleMedia = (nextMode) => mode === nextMode ? closePanel(true) : openPanel(nextMode);
    const image = button("Add image", () => toggleMedia("image"));
    const video = button("Add video", () => toggleMedia("video"));
    const tools = { image, video };
    for (const control of Object.values(tools)) {
      control.setAttribute("aria-controls", panel.id);
      control.setAttribute("aria-expanded", "false");
      toolbar.append(control);
    }
    const preview = element("section", "editor-preview");
    preview.id = `${prefix}-reader`;
    preview.tabIndex = -1;
    const previewHead = element("div", "editor-head");
    const previewTitle = element("h2", "", "Live preview");
    previewTitle.id = `${prefix}-preview`;
    preview.setAttribute("aria-labelledby", previewTitle.id);
    const previewContent = element("div", "editor-preview-content");
    previewContent.id = `${prefix}-preview-content`;
    const previewMedia = element("div", "editor-preview-media");
    const loadMedia = button("Load media", () => {
      refreshPreview(true);
      previewContent.focus();
    });
    loadMedia.setAttribute("aria-controls", previewContent.id);
    previewMedia.append(loadMedia, element("span", "hint", "Connects to third-party media providers."));
    const wide = window.matchMedia("(min-width: 56rem)");
    const backToDraft = button("Back to draft", () => body.focus(), "button quiet editor-back-to-draft");
    previewHead.append(previewTitle, backToDraft);
    const previewHelp = element("p", "editor-help hint", "See how your text and links will look to readers.");
    const previewToggle = button("", () => {
      showPreview(preview.hidden);
      if (!preview.hidden && !wide.matches) preview.focus();
    });
    previewToggle.setAttribute("aria-controls", preview.id);
    writingHead.append(writingTitle, previewToggle);
    writing.append(writingHead, help, toolbar, panel, field, footer);
    preview.append(previewHead, previewHelp, previewContent, previewMedia);
    node.append(writing, preview);

    function showPreview(visible) {
      preview.hidden = !visible;
      node.classList.toggle("editor-with-preview", visible);
      previewToggle.textContent = visible ? "Hide preview" : "Show preview";
      previewToggle.setAttribute("aria-expanded", String(visible));
      if (visible) refreshPreview();
      else previewContent.replaceChildren();
    }

    function draftStatus(message) {
      if (draft.textContent !== message) draft.textContent = message;
    }

    function saveDraft() {
      if (!storageKey) return;
      try {
        if (body.value) window.localStorage.setItem(storageKey, body.value);
        else window.localStorage.removeItem(storageKey);
        draftStatus(body.value ? "Draft saved on this device" : "Drafts stay on this device");
      } catch {
        draftStatus("Draft could not be saved on this device");
      }
    }

    function refreshPreview(embeds = false) {
      const text = body.value.trim();
      previewContent.replaceChildren(...(text
        ? renderBody(text, { embeds })
        : [element("p", "editor-preview-empty", "Your post will appear here as you write.")]));
      previewMedia.hidden = embeds || !Array.from(previewContent.querySelectorAll("a[href]"))
        .some((anchor) => mediaURL(new URL(anchor.href)));
      if (embeds) previewContent.tabIndex = -1;
      else previewContent.removeAttribute("tabindex");
    }

    function refresh() {
      const length = body.value.length;
      const tooLong = hasLimit && length > maxLength;
      count.textContent = hasLimit
        ? `${number.format(length)} / ${number.format(maxLength)} characters`
        : `${number.format(length)} ${length === 1 ? "character" : "characters"}`;
      count.classList.toggle("editor-count-over", tooLong);
      body.setCustomValidity(tooLong ? `Shorten the post to ${number.format(maxLength)} characters or fewer.`
        : length && !body.value.trim() ? "Write something before publishing." : "");
      if (!preview.hidden) refreshPreview();
    }

    function setMediaError(message = "") {
      mediaError.textContent = message;
      if (message) urlInput.setAttribute("aria-invalid", "true");
      else urlInput.removeAttribute("aria-invalid");
    }

    function openPanel(nextMode) {
      if (mode !== nextMode) urlInput.value = "";
      mode = nextMode;
      for (const [key, control] of Object.entries(tools)) {
        control.setAttribute("aria-expanded", String(key === mode));
      }
      mediaLabel.textContent = mediaTools[mode].title;
      mediaHint.textContent = mediaTools[mode].hint;
      urlInput.placeholder = mediaTools[mode].example;
      setMediaError();
      panel.hidden = false;
      urlInput.focus();
    }

    function closePanel(returnFocus) {
      if (mode) {
        const trigger = tools[mode];
        trigger.setAttribute("aria-expanded", "false");
        if (returnFocus) trigger.focus();
      }
      mode = undefined;
      panel.hidden = true;
      urlInput.value = "";
      setMediaError();
    }

    function insertMedia() {
      const raw = urlInput.value.trim();
      let url;
      if (/^https:\/\//i.test(raw) && !/\s/.test(raw)) {
        try { url = new URL(raw); } catch { /* Report invalid URLs below. */ }
      }
      const tool = mediaTools[mode];
      let error;
      if (!raw) error = "Enter a media URL.";
      else if (!url || url.protocol !== "https:" || url.username || url.password || url.port) {
        error = "Enter a valid HTTPS URL without a username, password, or custom port.";
      } else if (!tool.accepts(url, mediaURL(url))) {
        error = tool.error;
      } else {
        // Preserve existing prose and place the URL after the caret or selection.
        const end = body.selectionEnd;
        const before = end > 0 && body.value[end - 1] !== "\n" ? "\n" : "";
        const after = body.value[end] === "\n" ? "" : "\n";
        const addition = `${before}${url.href}${after}`;
        if (!hasLimit || body.value.length + addition.length <= maxLength) {
          body.setRangeText(addition, end, end, "end");
          if (!after) body.setSelectionRange(end + addition.length + 1, end + addition.length + 1);
          closePanel(false);
          body.focus();
          body.dispatchEvent(new Event("input", { bubbles: true }));
          return;
        }
        error = "This link would make your post too long. Shorten the post and try again.";
      }
      setMediaError(error);
      urlInput.focus();
    }

    urlInput.addEventListener("input", () => setMediaError());
    panel.addEventListener("keydown", (event) => {
      if (event.isComposing) return;
      if (event.key === "Escape") {
        event.preventDefault();
        closePanel(true);
      } else if (event.key === "Enter" && event.target === urlInput) {
        event.preventDefault();
        insertMedia();
      }
    });
    body.addEventListener("input", () => {
      saveDraft();
      refresh();
    });
    if (storageKey) {
      try {
        body.value = window.localStorage.getItem(storageKey) || "";
        body.setSelectionRange(body.value.length, body.value.length);
        draftStatus(body.value ? "Draft recovered from this device" : "Drafts stay on this device");
      } catch {
        draftStatus("Local draft storage is unavailable");
      }
    }
    showPreview(wide.matches);
    refresh();
    return {
      node,
      body,
      clear() {
        body.value = "";
        closePanel(false);
        saveDraft();
        refresh();
      },
    };
  }

  window.RepostEditor = { create };
})();
