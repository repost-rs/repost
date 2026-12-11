"use strict";

const main = document.querySelector("#content");
const dialog = document.querySelector("#dialog");
const toast = document.querySelector("#toast");
const svgNS = "http://www.w3.org/2000/svg";
const paths = {
  compass: "M22 12a10 10 0 1 1-20 0 10 10 0 0 1 20 0Zm-6-4-2.5 5.5L8 16l2.5-5.5L16 8Z",
  following: "M16 21v-2a4 4 0 0 0-4-4H6a4 4 0 0 0-4 4v2M9 11a4 4 0 1 0 0-8 4 4 0 0 0 0 8Zm10-3v6m-3-3h6",
  user: "M20 21v-2a4 4 0 0 0-4-4H8a4 4 0 0 0-4 4v2m8-10a4 4 0 1 0 0-8 4 4 0 0 0 0 8Z",
  edit: "m13.5 6.5 4 4M4 20l4.5-1 11-11a2.8 2.8 0 0 0-4-4l-11 11L4 20Z",
  settings: "M3 6h18M3 12h18M3 18h18M8 4v4m8 2v4m-6 2v4",
  wallet: "M20 7V5a2 2 0 0 0-2-2H6a3 3 0 0 0 0 6h13a2 2 0 0 1 2 2v7a2 2 0 0 1-2 2H6a3 3 0 0 1-3-3V6m18 6h-5a2 2 0 0 0 0 4h5",
  arrow: "M19 12H5m7-7-7 7 7 7",
  share: "M12 16V3m-4 4 4-4 4 4M5 12v7a2 2 0 0 0 2 2h10a2 2 0 0 0 2-2v-7",
  mark: "M4 9h13l-3-3m3 3-3 3m6 3H7l3-3m-3 3 3 3",
  repost: "m17 2 4 4-4 4M3 11V8a2 2 0 0 1 2-2h16M7 22l-4-4 4-4m14-1v3a2 2 0 0 1-2 2H3",
  lock: "M7 11V8a5 5 0 0 1 10 0v3M6 11h12a2 2 0 0 1 2 2v6a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2v-6a2 2 0 0 1 2-2Zm6 4v2",
  close: "m6 6 12 12M6 18 18 6",
  logout: "M10 17l5-5-5-5m5 5H3m10-9h6a2 2 0 0 1 2 2v14a2 2 0 0 1-2 2h-6",
};

let me = null;
let renderVersion = 0;
let modalVersion = 0;
let pollTimer;
let toastTimer;
let assets;
let theme = "system";
try {
  const saved = localStorage.getItem("repost-theme");
  if (saved === "light" || saved === "dark") theme = saved;
} catch { /* Storage is optional. */ }
applyTheme();

const dollars = new Intl.NumberFormat("en-US", { style: "currency", currency: "USD" });
const dates = new Intl.DateTimeFormat(undefined, { dateStyle: "medium", timeStyle: "short" });
const money = (cents) => dollars.format(cents / 100);
const segment = (value) => encodeURIComponent(value);
const profileURL = (handle) => `/u/${segment(handle)}`;
const postURL = (slug) => `/${segment(slug)}`;
const postAPI = (slug) => `/api/posts/${segment(slug)}`;
const userAPI = (handle) => `/api/users/${segment(handle)}`;

function element(tag, className, text) {
  const node = document.createElement(tag);
  if (className) node.className = className;
  if (text != null) node.textContent = text;
  return node;
}

function icon(name) {
  const svg = document.createElementNS(svgNS, "svg");
  svg.setAttribute("class", "icon");
  svg.setAttribute("aria-hidden", "true");
  svg.setAttribute("viewBox", "0 0 24 24");
  svg.setAttribute("fill", "none");
  svg.setAttribute("stroke", "currentColor");
  svg.setAttribute("stroke-width", "1.65");
  svg.setAttribute("stroke-linecap", "round");
  svg.setAttribute("stroke-linejoin", "round");
  const path = document.createElementNS(svgNS, "path");
  path.setAttribute("d", paths[name]);
  svg.append(path);
  return svg;
}

function labeled(node, label, glyph) {
  if (glyph) node.append(icon(glyph));
  if (label) node.append(element("span", "", label));
  return node;
}

function link(href, label, className = "", glyph) {
  const anchor = element("a", className);
  anchor.href = href;
  anchor.dataset.route = "";
  return labeled(anchor, label, glyph);
}

function button(label, callback, { className = "button", glyph, type = "button", ariaLabel } = {}) {
  const node = element("button", className);
  node.type = type;
  if (ariaLabel) node.setAttribute("aria-label", ariaLabel);
  if (callback) node.addEventListener("click", callback);
  return labeled(node, label, glyph);
}

function group(className, ...children) {
  const wrapper = element("div", className);
  wrapper.append(...children);
  return wrapper;
}

async function api(path, method = "GET", data) {
  const options = { method, credentials: "same-origin", mode: "same-origin", cache: "no-store", headers: { Accept: "application/json" } };
  if (data !== undefined) {
    options.headers["Content-Type"] = "application/json";
    options.body = JSON.stringify(data);
  }
  const response = await fetch(path, options);
  const payload = await response.json().catch(() => undefined);
  if (!response.ok) throw new Error(payload?.error || `Request failed (${response.status}).`);
  if (payload === undefined && method === "GET") throw new Error("The server returned an unexpected response.");
  return payload;
}

function notify(message) {
  clearTimeout(toastTimer);
  toast.textContent = message;
  toastTimer = setTimeout(() => { toast.textContent = ""; }, 4200);
}

function applyTheme() {
  if (theme === "system") delete document.documentElement.dataset.theme;
  else document.documentElement.dataset.theme = theme;
}

function brand() {
  const anchor = link("/", "", "brand");
  const mark = element("span", "brand-mark");
  mark.append(icon("mark"));
  anchor.append(mark, element("span", "", "Repost"));
  return anchor;
}

function current(node, active) {
  if (active) node.setAttribute("aria-current", "page");
  return node;
}

function navLinks(route, mobile) {
  const navItem = (href, label, glyph, active, extra = "") =>
    current(link(href, label, `nav-item ${extra}`.trim(), glyph), active);
  const items = [
    navItem("/", "Discover", "compass", route.page === "feed" && !route.following),
    navItem("/?following=true", "Following", "following", route.page === "feed" && route.following),
  ];
  const profile = me
    ? navItem(profileURL(me.handle), mobile ? "Profile" : `@${me.handle}`, "user", route.page === "profile" && route.value === me.handle)
    : button("Sign in", () => auth(), { className: mobile ? "nav-item" : "button primary", glyph: "user" });
  const compose = navItem("/?view=compose", mobile ? "Write" : "Write a post", "edit", route.page === "compose", "compose-link");
  if (mobile) return [...items, compose, profile];
  items.push(compose);
  if (me) items.push(navItem("/?view=earnings", "Earnings", "wallet", route.page === "earnings"));
  items.push(navItem("/?view=settings", "Settings", "settings", route.page === "settings"));
  return [items, profile];
}

function renderChrome(route) {
  const sidebar = document.querySelector("#sidebar");
  const mobileHeader = document.querySelector("#mobile-header");
  const mobileNav = document.querySelector("#mobile-nav");
  const rail = document.querySelector("#rail");
  const [items, profile] = navLinks(route, false);
  const nav = element("nav");
  nav.setAttribute("aria-label", "Navigation");
  nav.append(...items);
  const account = group("sidebar-account", profile);
  if (me) account.append(button("Sign out", signOut, { className: "button quiet", glyph: "logout" }));
  sidebar.replaceChildren(brand(), nav, account);
  mobileHeader.replaceChildren(brand(), current(link("/?view=settings", "Settings", "button quiet", "settings"), route.page === "settings"));
  mobileNav.replaceChildren(...navLinks(route, true));
  const railCard = element("section", "rail-card");
  railCard.append(
    element("div", "eyebrow", "Pass it on"),
    element("h2", "", "Good work travels."),
    element("p", "", "Follow independent voices, support the work you love, and earn when your repost leads to a sale."),
    me ? link("/?view=compose", "Write a post", "button", "edit")
      : button("Create an account", () => auth("register"), { className: "button" }),
  );
  rail.replaceChildren(railCard, element("div", "rail-footer muted", "Repost · Independent publishing"));
}

function getRoute() {
  const query = new URLSearchParams(location.search);
  const pathname = location.pathname;
  if (pathname === "/") {
    const view = query.get("view");
    if (["settings", "compose", "earnings"].includes(view)) return { page: view };
    return { page: "feed", following: query.get("following") === "true" };
  }
  try {
    const profile = /^\/u\/([^/]+)\/?$/.exec(pathname);
    if (profile) return { page: "profile", value: decodeURIComponent(profile[1]) };
    const post = /^\/([^/]+)\/?$/.exec(pathname);
    if (post) return { page: "post", value: decodeURIComponent(post[1]) };
  } catch { /* An invalid encoded path is not a route. */ }
  return { page: "missing" };
}

function navigate(url) {
  if (url !== location.pathname + location.search) history.pushState(null, "", url);
  closeModal();
  window.scrollTo(0, 0);
  main.focus({ preventScroll: true });
  void render();
}

document.addEventListener("click", (event) => {
  const anchor = event.target.closest("a[data-route]");
  if (!anchor || event.defaultPrevented || event.button !== 0 || event.metaKey || event.ctrlKey || event.shiftKey || event.altKey) return;
  const url = new URL(anchor.href);
  if (url.origin !== location.origin) return;
  event.preventDefault();
  navigate(url.pathname + url.search);
});

window.addEventListener("popstate", () => {
  closeModal();
  void render();
});

function heading(title, eyebrow, description, small = false) {
  const header = element("header", small ? "page-heading heading-small" : "page-heading");
  if (eyebrow) header.append(element("div", "eyebrow", eyebrow));
  header.append(element("h1", "", title));
  if (description) header.append(element("p", "", description));
  return header;
}

function empty(title, description, action) {
  const node = element("section", "empty");
  node.append(element("h2", "", title), element("p", "", description));
  if (action) node.append(group("actions", action));
  return node;
}

function gate(title, description) {
  return empty(title, description, button("Sign in", () => auth(), { className: "button primary" }));
}

async function render() {
  const version = ++renderVersion;
  const route = getRoute();
  renderChrome(route);
  main.setAttribute("aria-busy", "true");
  main.replaceChildren(element("div", "loading", "Loading…"));
  let page;
  try {
    switch (route.page) {
      case "feed": page = await feed(route.following); break;
      case "profile": page = await profile(route.value); break;
      case "post": page = await postPage(route.value); break;
      case "compose": page = compose(); break;
      case "settings": page = settings(); break;
      case "earnings": page = await earnings(); break;
      default: page = ["Not found", heading("Not found"), empty("Nothing here", "That page doesn't exist.", link("/", "Go to Discover", "button"))];
    }
  } catch (error) {
    page = ["Unavailable", heading("Couldn’t load this page"), empty("Something went wrong", error.message,
      button("Try again", () => void render(), { className: "button" }))];
  }
  if (version !== renderVersion) return;
  const [title, ...nodes] = page;
  document.title = `${title} · Repost`;
  main.replaceChildren(...nodes);
  main.removeAttribute("aria-busy");
}

async function feed(following) {
  const header = heading(following ? "Following" : "Discover", "The feed", following
    ? "The latest from the people you follow."
    : "Independent voices and work worth passing on.");
  header.className = "hero";
  const tabs = element("nav", "tabs");
  tabs.setAttribute("aria-label", "Feeds");
  tabs.append(current(link("/", "Discover", "tab"), !following), current(link("/?following=true", "Following", "tab"), following));
  const title = following ? "Following" : "Discover";
  if (following && !me) return [title, header, tabs, gate("Make this feed yours", "Sign in to follow your favorite writers and see their posts here.")];
  const posts = await api(`/api/feed${following ? "?following=true" : ""}`);
  return [title, header, tabs, posts.length ? postList(posts) : following
    ? empty("Your feed is quiet", "Follow someone to see their posts here.", link("/", "Explore Discover", "button"))
    : empty("The feed is quiet", "New posts will appear here as they’re published.", me
      ? link("/?view=compose", "Write a post", "button", "edit")
      : button("Create an account", () => auth("register")))];
}

function avatar(handle, large = false) {
  const node = element("span", large ? "avatar profile-avatar" : "avatar", Array.from(handle)[0]?.toUpperCase() || "?");
  node.setAttribute("aria-hidden", "true");
  return node;
}

function handleLink(handle) {
  return link(profileURL(handle), `@${handle}`, "handle");
}

async function profile(handle) {
  const data = await api(userAPI(handle));
  const { user, subscribed, posts } = data;
  const own = me?.handle === user.handle;
  const header = heading(`@${user.handle}`, "Profile", "", true);
  header.prepend(avatar(user.handle, true));
  if (user.bio) header.append(element("p", "profile-bio", user.bio));
  const actions = group("actions");
  if (own) {
    actions.append(link("/?view=settings", "Edit profile", "button", "settings"), link("/?view=earnings", "Earnings", "button", "wallet"));
  } else {
    let following = Boolean(data.following);
    const toggle = button(following ? "Following" : "Follow", async () => {
      if (!me) return auth();
      await withButton(toggle, async () => {
        ({ following } = await api(`${userAPI(user.handle)}/follow`, "POST"));
        toggle.textContent = following ? "Following" : "Follow";
        toggle.setAttribute("aria-pressed", String(following));
      });
    });
    toggle.setAttribute("aria-pressed", String(following));
    actions.append(toggle);
    if (subscribed) actions.append(element("span", "order-status", "Subscribed"));
    else if (user.subscription_price > 0) actions.append(subscriptionButton(user.handle, user.subscription_price));
  }
  header.append(actions);
  return [`@${user.handle}`, header, element("h2", "section-heading", "Posts"),
    posts.length ? postList(posts) : empty("No posts yet", own ? "Your posts will appear on your profile." : "This writer hasn’t published anything yet.",
      own ? link("/?view=compose", "Write a post", "button", "edit") : null)];
}

async function postPage(slug) {
  // Fetch the detail endpoint for the actual permalink, never while rendering a card.
  const post = await api(postAPI(slug));
  return ["Post", link("/", "Discover", "button quiet back", "arrow"), element("h1", "visually-hidden", `Post by @${post.author}`), postCard(post, true, slug)];
}

function postList(posts) {
  return group("posts", ...posts.map((post) => postCard(post)));
}

function postCard(post, detail = false, slug = post.slug) {
  const article = element("article", detail ? "post post-detail" : "post");
  if (!detail && post.reposted_by) {
    const credit = group("repost-credit", icon("repost"), handleLink(post.reposted_by), element("span", "", "reposted"));
    article.append(credit);
  }
  const when = new Date(post.created_at * 1000);
  const date = element("time", "", Number.isNaN(when.getTime()) ? "Post" : dates.format(when));
  if (!Number.isNaN(when.getTime())) date.dateTime = when.toISOString();
  const details = link(postURL(slug), "", "date");
  details.append(date);
  article.append(group("byline", avatar(post.author), group("byline-text", handleLink(post.author), details)));
  if (post.body == null) {
    const lock = element("section", "locked");
    const title = element("h2");
    title.append(icon("lock"), element("span", "", post.subscribers_only ? "For subscribers only" : "This post is locked"));
    const actions = group("actions");
    const canUnlock = !post.subscribers_only && post.price > 0;
    if (canUnlock) actions.append(button(`Unlock for ${money(post.price)}`, () => void checkout("post", slug, post.price), { className: "button primary" }));
    if (post.subscription_price > 0) actions.append(subscriptionButton(post.author, post.subscription_price, !canUnlock));
    lock.append(title, element("p", "", actions.childElementCount === 2
      ? "Unlock just this post, or subscribe for access to this writer’s paid work."
      : canUnlock ? "Unlock this post to read the full text."
        : post.subscription_price > 0 ? "Subscribe to read this writer’s paid work." : "This post is not available to read."), actions);
    article.append(lock);
  } else {
    article.append(...postBody(post.body));
  }
  const share = button("Share", () => {
    if (!me) return shareLink(slug);
    void withButton(share, async () => {
      const result = await api(`${postAPI(slug)}/share`, "POST");
      shareLink(result.slug);
    });
  }, { className: "button quiet", glyph: "share" });
  const repost = button("Repost", () => {
    if (!me) return auth();
    void withButton(repost, async () => {
      const result = await api(`${postAPI(slug)}/repost`, "POST");
      notify("Reposted to your profile.");
      navigate(postURL(result.slug));
    });
  }, { className: "button quiet", glyph: "repost" });
  const actions = group("post-actions");
  if (!detail) actions.append(link(postURL(slug), "Open post", "button quiet"));
  if (me?.handle !== post.author) actions.append(repost);
  actions.append(share);
  article.append(actions);
  return article;
}

function mediaURL(url) {
  if (url.protocol !== "https:" || url.username || url.password || url.port) return;
  const host = url.hostname;
  let videoId;
  if (host === "youtu.be") videoId = /^\/([A-Za-z0-9_-]{11})\/?$/.exec(url.pathname)?.[1];
  if (["youtube.com", "www.youtube.com", "m.youtube.com"].includes(host)) {
    videoId = url.pathname === "/watch" ? url.searchParams.get("v")
      : /^\/(?:shorts|embed)\/([A-Za-z0-9_-]{11})\/?$/.exec(url.pathname)?.[1];
  }
  if (videoId && /^[A-Za-z0-9_-]{11}$/.test(videoId)) {
    return { type: "iframe", url: `https://www.youtube-nocookie.com/embed/${videoId}`, title: "YouTube video" };
  }
  if (["vimeo.com", "www.vimeo.com", "player.vimeo.com"].includes(host)) {
    const id = /^\/(?:video\/)?(\d+)\/?$/.exec(url.pathname)?.[1];
    if (id) return { type: "iframe", url: `https://player.vimeo.com/video/${id}`, title: "Vimeo video" };
  }
  if (host === "i.imgur.com" && /^\/[A-Za-z0-9]+\.(?:png|jpe?g|gif|webp|avif)$/i.test(url.pathname)) {
    return { type: "img", url: url.href };
  }
  if (host === "images.unsplash.com" && /^\/photo-[A-Za-z0-9-]+$/.test(url.pathname)) {
    return { type: "img", url: url.href };
  }
  if (host === "i.imgur.com" && /^\/[A-Za-z0-9]+\.(?:mp4|webm)$/i.test(url.pathname)) {
    return { type: "video", url: url.href };
  }
}

function postBody(body) {
  const prose = element("div", "post-text");
  const media = group("post-media");
  const embedded = new Set();
  let cursor = 0;
  for (const match of body.matchAll(/https?:\/\/[^\s<>"']+/gi)) {
    const raw = match[0].replace(/[.,!?;:)\]}]+$/, "");
    let url;
    try { url = new URL(raw); } catch { continue; }
    if (!["https:", "http:"].includes(url.protocol) || url.username || url.password) continue;
    prose.append(body.slice(cursor, match.index));
    const anchor = element("a", "", raw);
    anchor.href = url.href;
    anchor.target = "_blank";
    anchor.rel = "noopener noreferrer nofollow ugc";
    prose.append(anchor);
    cursor = match.index + raw.length;
    const embed = mediaURL(url);
    if (!embed || embedded.has(embed.url) || embedded.size >= 3) continue;
    embedded.add(embed.url);
    const node = element(embed.type, "embed");
    if (embed.type === "iframe") {
      node.title = embed.title;
      node.loading = "lazy";
      node.referrerPolicy = "strict-origin-when-cross-origin";
      node.setAttribute("sandbox", "allow-scripts allow-same-origin allow-presentation");
      node.allow = "fullscreen; encrypted-media; picture-in-picture";
      node.allowFullscreen = true;
    } else if (embed.type === "img") {
      node.alt = "Image attached to post";
      node.loading = "lazy";
      node.referrerPolicy = "no-referrer";
    } else {
      node.controls = true;
      node.playsInline = true;
      node.preload = "none";
    }
    node.src = embed.url;
    media.append(node);
  }
  prose.append(body.slice(cursor));
  return embedded.size ? [prose, media] : [prose];
}

function field(label, control, hint) {
  const wrapper = element("label", "field");
  wrapper.append(element("span", "", label), control);
  if (hint) wrapper.append(element("span", "hint", hint));
  return wrapper;
}

function input(type, name, value = "") {
  const control = element("input");
  control.type = type;
  control.name = name;
  control.value = value;
  return control;
}

function textarea(name, value = "", className = "") {
  const control = element("textarea", className);
  control.name = name;
  control.value = value;
  return control;
}

function select(name, choices) {
  const control = element("select");
  control.name = name;
  for (const [value, label] of choices) {
    const option = element("option", "", label);
    option.value = value;
    control.append(option);
  }
  return control;
}

function cents(value) {
  const match = /^(\d+)(?:\.(\d{1,2}))?$/.exec(value.trim());
  const result = match && (Number(match[1]) * 100 + Number((match[2] || "").padEnd(2, "0")));
  if (!match || !Number.isSafeInteger(result)) throw new Error("Enter a dollar amount with up to two decimal places, such as 2.50.");
  return result;
}

function priceInput(name, current = 0) {
  const control = input("text", name, (current / 100).toFixed(2));
  control.inputMode = "decimal";
  control.required = true;
  return control;
}

function makeForm(label, fields, onSubmit, className = "form") {
  const form = element("form", className);
  const error = element("p", "form-error");
  error.setAttribute("role", "alert");
  const submit = button(label, null, { type: "submit", className: "button primary" });
  form.append(...fields, error, group("actions", submit));
  form.addEventListener("submit", async (event) => {
    event.preventDefault();
    if (submit.disabled) return;
    error.textContent = "";
    submit.disabled = true;
    try { await onSubmit(new FormData(form)); }
    catch (failure) { error.textContent = failure.message; }
    finally { submit.disabled = false; }
  });
  return form;
}

async function withButton(control, run) {
  if (control.disabled) return;
  control.disabled = true;
  try { await run(); }
  catch (error) { notify(error.message); }
  finally { control.disabled = false; }
}

function compose() {
  const header = heading("Write a post", "Compose", "Choose who can read your work.", true);
  if (!me) return ["Compose", header, gate("Sign in to publish", "Create an account or sign in to share something new.")];
  const body = textarea("body", "", "compose-body");
  body.required = true;
  body.placeholder = "What’s worth passing on?";
  const hasSubscription = me.subscription_price > 0;
  const choices = [["free", "Free"], ["paid", "Individually priced"]];
  if (hasSubscription) choices.push(["subscribers", "Subscribers only"]);
  const access = select("access", choices);
  const price = priceInput("price");
  const priceField = field("Price (USD)", price, "Readers can buy this post on its own.");
  const updatePrice = () => {
    priceField.hidden = price.disabled = access.value !== "paid";
  };
  access.addEventListener("change", updatePrice);
  updatePrice();
  const form = makeForm("Publish post", [
    field("Post", body, "Plain text only. Links to supported media can include a preview."),
    field("Who can read this?", access, hasSubscription ? "Active subscribers can also read individually priced posts." : "Set a subscription price in Settings to publish subscriber-only posts."),
    priceField,
  ], async (data) => {
    const text = data.get("body").trim();
    if (!text) throw new Error("Write something before publishing.");
    const selected = data.get("access");
    const charge = selected === "paid" ? cents(data.get("price")) : 0;
    if (selected === "paid" && !charge) throw new Error("Enter a price above $0.00 or choose Free.");
    const post = await api("/api/posts", "POST", { body: text, price: charge, subscribers_only: selected === "subscribers" });
    notify("Post published.");
    navigate(postURL(post.slug));
  }, "form page-form");
  return ["Compose", header, form];
}

function settings() {
  const header = heading("Settings", "Account", "Manage your profile, subscriptions, and payouts.", true);
  const selector = select("theme", [["system", "Use device theme"], ["light", "Light"], ["dark", "Dark"]]);
  selector.value = theme;
  selector.addEventListener("change", () => {
    theme = selector.value;
    applyTheme();
    try { localStorage.setItem("repost-theme", theme); } catch { /* Storage is optional. */ }
  });
  const appearance = group("form page-form", field("Appearance", selector));
  if (!me) return ["Settings", header, appearance, gate("Sign in to edit your profile", "Appearance is saved on this device.")];
  const commission = input("text", "commission", (me.commission_bps / 100).toFixed(2));
  commission.inputMode = "decimal";
  commission.required = true;
  const payout = input("text", "payout_address", me.payout_address || "");
  payout.spellcheck = false;
  payout.autocapitalize = "off";
  const form = makeForm("Save settings", [
    field("Bio", textarea("bio", me.bio)),
    field("30-day subscription price (USD)", priceInput("subscription_price", me.subscription_price), "Set $0.00 to turn subscriptions off."),
    field("Repost commission (%)", commission, "The percentage of an attributed sale that goes to the referrer."),
    field("Payout address", payout, "Use an address compatible with the assets you intend to receive."),
  ], async (data) => {
    const bps = cents(data.get("commission"));
    if (bps > 10000) throw new Error("Enter a commission between 0% and 100%.");
    const changes = {
      bio: data.get("bio").trim(),
      subscription_price: cents(data.get("subscription_price")),
      commission_bps: bps,
      payout_address: data.get("payout_address").trim(),
    };
    const previous = me;
    const result = await api("/api/settings", "PUT", changes);
    if (me === previous) me = result?.handle ? result : { ...previous, ...changes };
    notify("Settings saved.");
  }, "form page-form");
  return ["Settings", header, appearance, form,
    group("page-form actions", link("/?view=earnings", "Earnings", "button", "wallet"), button("Sign out", signOut, { glyph: "logout" }))];
}

async function earnings() {
  const header = heading("Earnings", "Your activity", "See what you’ve earned as an author or referrer.", true);
  if (!me) return ["Earnings", header, gate("Sign in to see earnings", "Your earnings and payout details are private.")];
  const [rows, paymentAssets] = await Promise.all([api("/api/earnings"), loadAssets().catch(() => [])]);
  if (!rows.length) return ["Earnings", header, empty("No earnings yet", "Completed sales that credit you will appear here.")];
  const list = element("ul", "earnings-list");
  for (const row of rows) {
    const item = element("li", "earning");
    item.append(
      element("strong", "", assetAmount(row.amount, row.asset, paymentAssets).label),
      element("p", "muted", `${row.role} · Order ${row.order_id}`),
      element("p", "", row.payout_address ? `Payout address: ${row.payout_address}` : "No payout address recorded"),
    );
    list.append(item);
  }
  return ["Earnings", header, list];
}

function showModal(title, ...nodes) {
  clearTimeout(pollTimer);
  const version = ++modalVersion;
  const headingNode = element("h2", "", title);
  headingNode.id = "dialog-title";
  const dismiss = button("", closeModal, { glyph: "close", ariaLabel: "Close dialog", className: "button quiet icon-only" });
  dialog.replaceChildren(group("dialog-head", headingNode, dismiss), group("dialog-body", ...nodes));
  if (!dialog.open) dialog.showModal();
  else (dialog.querySelector("input, select, textarea") || dismiss).focus();
  return version;
}

function closeModal() {
  clearTimeout(pollTimer);
  ++modalVersion;
  if (dialog.open) dialog.close();
}

dialog.addEventListener("cancel", (event) => {
  event.preventDefault();
  closeModal();
});

function auth(mode = "login", next) {
  const register = mode === "register";
  const verb = register ? "Create an account" : "Sign in";
  const handle = input("text", "handle");
  handle.required = true;
  handle.autocomplete = "username";
  handle.autocapitalize = "off";
  handle.spellcheck = false;
  handle.autofocus = true;
  const password = input("password", "password");
  password.required = true;
  password.autocomplete = register ? "new-password" : "current-password";
  const form = makeForm(verb, [field("Handle", handle), field("Password", password)], async (data) => {
    me = await api(`/api/${mode}`, "POST", { handle: data.get("handle").trim(), password: data.get("password") });
    closeModal();
    notify(register ? "Welcome to Repost." : "Signed in.");
    void render();
    if (next) next();
  });
  const footer = group("auth-switch muted", element("span", "", register ? "Already have an account? " : "New to Repost? "),
    button(register ? "Sign in" : "Create an account", () => auth(register ? "login" : "register", next), { className: "text-link" }));
  showModal(verb, form, footer);
}

async function signOut(event) {
  await withButton(event.currentTarget, async () => {
    await api("/api/logout", "POST");
    me = null;
    notify("Signed out.");
    void render();
  });
}

async function copy(value) {
  try {
    await navigator.clipboard.writeText(value);
    notify("Copied.");
  } catch {
    notify("Couldn’t copy automatically. Select the text and copy it manually.");
  }
}

function shareLink(slug) {
  const url = new URL(postURL(slug), location.origin).href;
  const control = input("text", "share_url", url);
  control.readOnly = true;
  control.addEventListener("focus", () => control.select());
  showModal("Share this post", element("p", "muted", me
    ? "Share this link so Repost can credit you for eligible sales."
    : "Copy the link to pass this post on."),
  group("form", field("Share link", control), group("actions", button("Copy link", () => void copy(url), { className: "button primary" }))));
}

function subscriptionButton(handle, price, primary = true) {
  return button(`Subscribe for ${money(price)}`, () => void checkout("subscription", handle, price), { className: primary ? "button primary" : "button" });
}

async function loadAssets() {
  if (!assets) assets = await api("/api/assets");
  return assets;
}

function assetAmount(amount, id, paymentAssets) {
  const units = String(amount);
  const asset = paymentAssets.find((entry) => entry.id === id);
  if (!asset) return { value: units, label: `${units} base units · ${id}` };
  const decimals = asset.decimals;
  if (!decimals || !/^\d+$/.test(units)) return { value: units, label: `${units} ${asset.label}` };
  const padded = units.padStart(decimals + 1, "0");
  const fraction = padded.slice(-decimals).replace(/0+$/, "");
  const value = `${padded.slice(0, -decimals)}${fraction ? `.${fraction}` : ""}`;
  return { value, label: `${value} ${asset.label}` };
}

async function checkout(kind, target, price) {
  if (!me) return auth("login", () => void checkout(kind, target, price));
  const version = showModal("Checkout", element("p", "muted", "Loading payment assets…"));
  try {
    await loadAssets();
    if (!dialog.open || version !== modalVersion) return;
    if (!assets.length) {
      showModal("Checkout", element("p", "muted", "No payment assets are available right now."));
      return;
    }
    const asset = select("asset", assets.map((entry) => [entry.id, `${entry.label} · ${entry.chain}`]));
    const form = makeForm("Get payment details", [field("Payment asset and network", asset)], async (data) => {
      const order = await api("/api/checkout", "POST", { kind, target, asset: data.get("asset") });
      if (!dialog.open || formVersion !== modalVersion) return;
      payment(order);
    });
    const formVersion = showModal("Checkout", element("p", "", kind === "post"
      ? `Unlock this post for ${money(price)}.`
      : `Subscribe to @${target} for 30 days for ${money(price)}.`), form);
  } catch (error) {
    if (dialog.open && version === modalVersion) showModal("Checkout unavailable", element("p", "form-error", error.message));
  }
}

function expiryDate(value) {
  const seconds = Number(value);
  const date = value != null && value !== "" && Number.isFinite(seconds) ? new Date(seconds * 1000) : new Date(value);
  return value == null || Number.isNaN(date.getTime()) ? null : date;
}

function payment(order) {
  const pill = element("span", "order-status");
  pill.setAttribute("role", "status");
  const details = element("dl", "order-details");
  const entries = new Map();
  for (const [key, label] of [["chain", "Network"], ["amount", "Exact amount"], ["address", "Payment address"], ["expires_at", "Expires"], ["id", "Order reference"]]) {
    const value = element("dd", key === "address" ? "order-address" : "");
    details.append(group("", element("dt", "", label), value));
    entries.set(key, value);
  }
  const copyAddress = button("Copy address", () => void copy(order.address), { className: "button primary" });
  const copyAmount = button("Copy amount", () => void copy(assetAmount(order.amount, order.asset, assets).value));
  const actionRow = group("actions", copyAddress, copyAmount);
  const result = element("div", "order-confirmation");
  const guidance = element("p", "muted", "Send only the selected asset on the network shown. This screen checks for payment automatically.");
  const version = showModal("Send payment", guidance, pill, details, actionRow, result);
  const success = new Set(["paid", "confirmed", "complete", "completed", "succeeded", "settled", "fulfilled"]);
  const terminal = new Set(["failed", "expired", "cancelled", "canceled", "refunded"]);

  const update = (currentOrder) => {
    order = currentOrder;
    const expires = expiryDate(order.expires_at);
    const status = String(order.status || "pending").toLowerCase();
    const elapsed = expires && expires.getTime() <= Date.now();
    const done = success.has(status);
    const stopped = terminal.has(status);
    pill.textContent = status;
    entries.get("chain").textContent = order.chain;
    entries.get("amount").textContent = assetAmount(order.amount, order.asset, assets).label;
    entries.get("address").textContent = order.address || "Preparing payment address…";
    entries.get("expires_at").textContent = expires ? dates.format(expires) : "Not specified";
    entries.get("id").textContent = order.id;
    if (done) {
      guidance.textContent = "Your payment was received.";
      actionRow.replaceChildren(button("Return to page", () => {
        closeModal();
        void render();
      }, { className: "button primary" }));
      result.replaceChildren();
      void render();
      return;
    }
    guidance.textContent = stopped || elapsed ? "Do not send another payment to this address."
      : "Send only the selected asset on the network shown. This screen checks for payment automatically.";
    copyAddress.disabled = copyAmount.disabled = Boolean(stopped || elapsed || !order.address);
    if (stopped) {
      result.textContent = "This order is no longer active.";
      return;
    }
    result.textContent = elapsed ? "The payment window has ended. Checking for final confirmation." : "";
    pollTimer = setTimeout(poll, elapsed ? 12000 : 4000);
  };

  const poll = async () => {
    if (!dialog.open || version !== modalVersion) return;
    try {
      const latest = await api(`/api/orders/${segment(order.id)}`);
      if (dialog.open && version === modalVersion) update(latest);
    } catch {
      if (!dialog.open || version !== modalVersion) return;
      result.textContent = "Can’t check payment right now. Retrying…";
      pollTimer = setTimeout(poll, 8000);
    }
  };
  update(order);
}

async function start() {
  try { me = await api("/api/me"); }
  catch (error) { notify(error.message); }
  await render();
}

void start();
