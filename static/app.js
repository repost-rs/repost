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
  message: "M21 11.5a8.5 8.5 0 0 1-8.5 8.5H4l1.4-4.4A8.5 8.5 0 1 1 21 11.5Z",
  close: "m6 6 12 12M6 18 18 6",
  logout: "M10 17l5-5-5-5m5 5H3m10-9h6a2 2 0 0 1 2 2v14a2 2 0 0 1-2 2h-6",
};

let me = null;
let renderVersion = 0;
let modalVersion = 0;
let pollTimer;
let toastTimer;
let assets;
let instance = {
  name: "Repost",
  tagline: "Good work travels.",
  description: "Independent voices and work worth passing on.",
  has_logo: false,
};
const pricing = window.RepostPricing;
const mediaURL = window.RepostMedia.match;
window.RepostAppearance.apply();

const dates = new Intl.DateTimeFormat(undefined, { dateStyle: "medium", timeStyle: "short" });
const segment = (value) => encodeURIComponent(value);
const profileURL = (handle) => `/u/${segment(handle)}`;
const postURL = (slug) => `/${segment(slug)}`;
const postAPI = (slug) => `/api/posts/${segment(slug)}`;
const userAPI = (handle) => `/api/users/${segment(handle)}`;
const settingsURL = (section = "appearance") => section === "appearance" ? "/?view=settings" : `/?view=settings&section=${section}`;
const offersSubscription = (account) => Boolean(account.subscription_amounts?.length);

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

function brand() {
  const anchor = link("/", "", "brand");
  const mark = element("span", "brand-mark");
  if (instance.has_logo) {
    const logo = element("img", "instance-logo");
    logo.src = "/static/instance-logo";
    logo.alt = "";
    mark.append(logo);
  } else {
    mark.append(icon("mark"));
  }
  anchor.append(mark, element("span", "brand-title", instance.name));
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
  if (me) {
    account.prepend(element("span", "sidebar-account-label", "Your account"));
    account.append(button("Sign out", signOut, { className: "button quiet", glyph: "logout" }));
  }
  sidebar.replaceChildren(brand(), group("sidebar-navigation", element("span", "nav-label", "Workspace"), nav), account);
  mobileHeader.replaceChildren(brand(), current(link("/?view=settings", "Settings", "button quiet", "settings"), route.page === "settings"));
  mobileNav.replaceChildren(...navLinks(route, true));
  const railCard = element("section", "rail-card");
  railCard.append(
    element("div", "eyebrow rail-kicker", "The reading room"),
    element("h2", "", instance.tagline),
    element("p", "", instance.description),
    element("hr", "rail-divider"),
    group("rail-feature", icon("following"), group("", element("strong", "", "Make it your feed"),
      element("span", "hint", "Follow writers you want to read again."))),
    group("rail-feature", icon("repost"), group("", element("strong", "", "Pass it on"),
      element("span", "hint", "Share a good post with someone else."))),
    me ? link("/?view=compose", "Write a post", "button", "edit")
      : button("Create an account", () => auth("register"), { className: "button" }),
  );
  rail.replaceChildren(railCard, group("rail-footer", element("span", "", instance.name),
    link("/?view=settings", "Appearance", "text-link")));
}

function getRoute() {
  const query = new URLSearchParams(location.search);
  const pathname = location.pathname;
  if (pathname === "/") {
    const view = query.get("view");
    if (view === "settings") return { page: view, section: query.get("section") };
    if (["compose", "earnings"].includes(view)) return { page: view };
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
  if (url !== location.pathname + location.search + location.hash) history.pushState(null, "", url);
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
  navigate(url.pathname + url.search + url.hash);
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
  if (["compose", "settings"].includes(route.page)) main.dataset.workspace = route.page;
  else delete main.dataset.workspace;
  main.setAttribute("aria-busy", "true");
  main.replaceChildren(element("div", "loading", "Loading…"));
  let page;
  try {
    switch (route.page) {
      case "feed": page = await feed(route.following); break;
      case "profile": page = await profile(route.value); break;
      case "post": page = await postPage(route.value); break;
      case "compose": page = await compose(); break;
      case "settings": page = await settings(route.section); break;
      case "earnings": page = await earnings(); break;
      default: page = ["Not found", heading("Not found"), empty("Nothing here", "That page doesn't exist.", link("/", "Go to Discover", "button"))];
    }
  } catch (error) {
    page = ["Unavailable", heading("Couldn’t load this page"), empty("Something went wrong", error.message,
      button("Try again", () => void render(), { className: "button" }))];
  }
  if (version !== renderVersion) return;
  const [title, ...nodes] = page;
  document.title = `${title} · ${instance.name}`;
  main.replaceChildren(...nodes);
  main.removeAttribute("aria-busy");
  if (route.page === "post" && location.hash === "#comments") {
    const discussion = document.querySelector("#comments");
    discussion?.focus({ preventScroll: true });
    discussion?.scrollIntoView({ block: "start" });
  }
}

async function feed(following) {
  const header = heading(following ? "Following" : "Discover", "The feed", following
    ? "The latest from the people you follow."
    : instance.description);
  header.className = "hero";
  header.firstElementChild.replaceWith(group("hero-topline", element("span", "eyebrow", following ? "Your reading list" : "The feed"),
    element("span", "hero-index", following ? "02 / FOLLOWING" : "01 / DISCOVER")));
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
    actions.append(link(settingsURL("profile"), "Edit profile", "button", "settings"), link("/?view=earnings", "Earnings", "button", "wallet"));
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
    else if (offersSubscription(user)) actions.append(subscriptionButton(user.handle));
  }
  header.append(actions);
  return [`@${user.handle}`, header, element("h2", "section-heading", "Posts"),
    posts.length ? postList(posts) : empty("No posts yet", own ? "Your posts will appear on your profile." : "This writer hasn’t published anything yet.",
      own ? link("/?view=compose", "Write a post", "button", "edit") : null)];
}

async function postPage(slug) {
  // Fetch the detail endpoint for the actual permalink, never while rendering a card.
  const post = await api(postAPI(slug));
  const masthead = element("header", "post-heading");
  masthead.append(link("/", "Back to Discover", "button quiet back", "arrow"),
    element("span", "post-kicker eyebrow", "From the feed"));
  const page = ["Post", masthead, postCard(post, true, slug)];
  if (post.body != null) {
    const panel = window.RepostComments.panel({ slug, me, acceptingComments: post.accepting_comments,
      signIn: () => auth(), api, notify });
    panel.id = "comments";
    panel.tabIndex = -1;
    page.push(panel);
  }
  return page;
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
  if (detail) {
    const title = element("h1", "post-title", "Post by ");
    title.append(handleLink(post.author));
    article.append(group("byline", avatar(post.author, true), group("byline-text", title, date)));
  } else {
    article.append(group("byline", avatar(post.author), group("byline-text", handleLink(post.author), details)));
  }
  if (post.body == null) {
    const lock = element("section", "locked paywall");
    const title = element("h2");
    title.append(icon("lock"), element("span", "", post.subscribers_only ? "For subscribers only" : "This post is locked"));
    const actions = group("actions");
    const canUnlock = !post.subscribers_only && Boolean(post.payment_amounts?.length);
    if (canUnlock) actions.append(button("Unlock post", () => void checkout("post", slug), { className: "button primary" }));
    if (offersSubscription(post)) actions.append(subscriptionButton(post.author, !canUnlock));
    const preview = group("paywall-preview", ...Array.from({ length: 3 }, () => element("span", "paywall-line")));
    preview.setAttribute("aria-hidden", "true");
    const inner = group("paywall-inner", element("span", "paywall-eyebrow eyebrow", "Support this writer"), title,
      element("p", "paywall-copy", actions.childElementCount === 2
      ? "Unlock just this post, or subscribe for access to this writer’s paid work."
      : canUnlock ? "Unlock this post to read the full text."
        : offersSubscription(post) ? "Subscribe to read this writer’s paid work." : "This post is not available to read."), actions);
    if (actions.childElementCount) inner.append(element("p", "paywall-note", "Review the price and network before paying."));
    lock.append(preview, inner);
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
  if (!detail && post.body != null && (post.accepting_comments || post.comment_count)) {
    const label = post.comment_count === 1 ? "1 comment" : post.comment_count ? `${post.comment_count} comments` : "Discuss";
    actions.append(link(`${postURL(slug)}#comments`, label, "button quiet", "message"));
  }
  if (me?.handle !== post.author) actions.append(repost);
  else if (detail) {
    if (!post.subscribers_only) actions.append(button("Edit prices", () => void editPostPrices(post, slug), { className: "button quiet", glyph: "edit" }));
    const toggle = button(post.comments_enabled ? "Close comments" : "Allow comments", () => {
      void withButton(toggle, async () => {
        const next = await api(`${postAPI(slug)}/comments/settings`, "PUT", { enabled: !post.comments_enabled });
        notify(next.accepting_comments ? "Comments are open." : next.enabled
          ? "Comments are allowed on this post, but disabled for your account."
          : "Comments are closed. Existing comments remain visible.");
        if (article.isConnected) void render();
      });
    }, { className: "button quiet", glyph: "message" });
    actions.append(toggle);
  }
  actions.append(share);
  article.append(actions);
  return article;
}

function postBody(body, { embeds = true } = {}) {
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
    const embed = embeds ? mediaURL(url) : null;
    if (!embed || embedded.has(embed.url) || embedded.size >= 3) continue;
    embedded.add(embed.url);
    media.append(window.RepostMedia.render(embed, url.href));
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

function checkbox(name, checked, label, hint = "") {
  const wrapper = element("label", "toggle-field");
  const control = input("checkbox", name);
  control.checked = checked;
  wrapper.append(control, group("toggle-copy", element("strong", "", label), element("span", "hint", hint)));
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

function hundredths(value, label) {
  const match = /^(\d+)(?:\.(\d{1,2}))?$/.exec(value.trim());
  const result = match && (Number(match[1]) * 100 + Number((match[2] || "").padEnd(2, "0")));
  if (!match || !Number.isSafeInteger(result)) throw new Error(`Enter ${label} with up to two decimal places.`);
  return result;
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

function selectedChains(account, catalog) {
  const supported = new Set(catalog.map((asset) => asset.chain));
  return account.payment_chains.filter((chain) => supported.has(chain));
}

async function compose() {
  const header = heading("Write a post", "Writer’s desk", "Draft your post, preview it, then choose who can read it.", true);
  if (!me) return ["Compose", header, gate("Sign in to publish", "Create an account or sign in to share something new.")];
  const account = me;
  const editor = window.RepostEditor.create({ handle: account.handle, renderBody: postBody, mediaURL, maxLength: 4_000 });
  const catalog = await loadAssets().catch(() => []);
  const chains = selectedChains(account, catalog);
  const hasSubscription = offersSubscription(account);
  const canPrice = Boolean(account.payout_address && chains.length);
  const choices = [["free", "Public"]];
  if (hasSubscription) choices.push(["subscribers", "Subscribers only"]);
  if (canPrice) choices.push(["paid", "Paid unlock"]);
  const access = select("access", choices);
  const amount = pricing.amounts(catalog, [], { legend: "Unlock prices", description: "Enter prices in the tokens readers can use for this post. Blank tokens won’t be offered." });
  amount.setChains(chains);
  const priceField = group("post-price-area", amount.node);
  const accessHelp = element("p", "workspace-description");
  accessHelp.id = "compose-access-help";
  access.setAttribute("aria-describedby", accessHelp.id);
  const updatePrice = () => {
    priceField.hidden = access.value !== "paid";
    accessHelp.textContent = {
      free: "Anyone can read this post. Readers must sign in to comment.",
      subscribers: "Only readers with an active subscription can read this post.",
      paid: "Readers can unlock just this post. Active subscribers already have access.",
    }[access.value];
  };
  access.addEventListener("change", updatePrice);
  updatePrice();
  const publishing = workspaceCard("Publishing", "Choose your audience and whether readers can respond.",
    group("publish-options",
      group("publish-audience", field("Who can read this?", access), accessHelp,
        !canPrice ? group("hint", "To sell individual posts, ", link(settingsURL("payments"), "set up payments", "text-link"), ".") : ""),
      checkbox("comments_enabled", true, "Allow comments on this post", account.comments_enabled
        ? "Readers with access can join the discussion." : "The account-wide pause in Settings takes precedence.")),
    priceField);
  const form = makeForm("Publish post", [
    editor.node, publishing,
  ], async (data) => {
    const text = data.get("body").trim();
    if (!text) throw new Error("Write something before publishing.");
    const selected = data.get("access");
    const payment_amounts = selected === "paid" ? amount.value() : [];
    if (selected === "paid" && !payment_amounts.length) throw new Error("Set a price in at least one token.");
    const post = await api("/api/posts", "POST", { body: text, payment_amounts,
      subscribers_only: selected === "subscribers", comments_enabled: data.has("comments_enabled") });
    editor.clear();
    notify("Post published.");
    navigate(postURL(post.slug));
  }, "form workspace-form compose-form");
  return ["Compose", header, form];
}

function workspaceCard(title, description, ...children) {
  const card = element("section", "workspace-card");
  card.append(element("h2", "", title), element("p", "workspace-description", description), ...children);
  return card;
}

let settingsSaving = false;

function accountSettingsForm(account, label, title, description, fields, read) {
  return workspaceCard(title, description, makeForm(label, fields, async (data) => {
    const currentAccount = me;
    if (currentAccount?.handle !== account.handle) throw new Error("Sign in again to save these settings.");
    if (settingsSaving) throw new Error("Another settings update is still saving. Try again in a moment.");
    // The API requires these account fields even when saving a different section.
    const changes = { bio: currentAccount.bio, commission_bps: currentAccount.commission_bps,
      payout_address: currentAccount.payout_address, ...read(data) };
    settingsSaving = true;
    try {
      const result = await api("/api/settings", "PUT", changes);
      if (me === currentAccount) me = result;
      notify("Settings saved.");
    } finally {
      settingsSaving = false;
    }
  }, "form workspace-form"));
}

async function settings(requestedSection) {
  const destinations = [
    ["appearance", "Appearance", "settings"],
    ["profile", "Profile", "user"],
    ["discussion", "Discussion", "message"],
    ["payments", "Payments", "wallet"],
    ["withdrawals", "Withdrawals", "share"],
  ];
  const section = destinations.some(([id]) => id === requestedSection) ? requestedSection : "appearance";
  const header = heading("Settings", "Preferences", "Personalize your browser or manage your account.", true);
  const nav = element("nav", "settings-nav");
  nav.setAttribute("aria-label", "Settings sections");
  for (const [id, label, glyph] of destinations) {
    if (!me && !["appearance", "profile", section].includes(id)) continue;
    nav.append(current(link(settingsURL(id), label, "nav-item", glyph), id === section));
  }
  const content = group("settings-content");
  const layout = group("settings-layout", nav, content);
  const account = me;
  if (section === "appearance") {
    content.append(window.RepostAppearance.panel());
  } else if (!account) {
    content.append(workspaceCard("Sign in to manage your account", "Appearance preferences don’t require an account.",
      group("actions", button("Sign in", () => auth(), { className: "button primary" }))));
  } else if (section === "profile") {
    content.append(accountSettingsForm(account, "Save profile", "Public profile", `This information appears on @${account.handle}’s profile.`,
      [field("Bio", textarea("bio", account.bio), "Tell readers a little about yourself.")], (data) => ({ bio: data.get("bio").trim() })),
    group("actions settings-account-actions", link(profileURL(account.handle), "View profile", "button", "user"),
      button("Sign out", signOut, { glyph: "logout" })));
  } else if (section === "discussion") {
    content.append(accountSettingsForm(account, "Save discussion settings", "Discussion", "Manage the default for all of your posts.",
      [checkbox("comments_enabled", account.comments_enabled, "Allow new comments across all my posts",
        "Turn off to pause discussions without deleting comments. You can also close comments on individual posts.")],
      (data) => ({ comments_enabled: data.has("comments_enabled") })));
  } else {
    try {
      content.append(section === "payments" ? await paymentSettings(account) : await withdrawalSettings(account));
    } catch (error) {
      content.append(workspaceCard("Couldn’t load these settings", error.message,
        group("actions", button("Try again", () => void render()))));
    }
  }
  const sectionTitle = destinations.find(([id]) => id === section)[1];
  return [`Settings · ${sectionTitle}`, header, layout];
}

async function paymentSettings(account) {
  const catalog = await loadAssets();
  const commission = input("text", "commission", (account.commission_bps / 100).toFixed(2));
  commission.inputMode = "decimal";
  commission.required = true;
  const payout = input("text", "payout_address", account.payout_address || "");
  payout.spellcheck = false;
  payout.autocapitalize = "off";
  const network = pricing.networks(catalog, selectedChains(account, catalog));
  const prices = pricing.amounts(catalog, account.subscription_amounts, {
    legend: "30-day subscription prices",
    description: "Set a price in each token you want to offer. Leave all blank to turn subscriptions off.",
  });
  prices.setChains(network.value());
  network.onChange(() => prices.setChains(network.value()));
  return accountSettingsForm(account, "Save payments", "Payments", "Set up paid posts and subscriptions.",
    [field("Payout address", payout, "Use an EVM wallet you control on the networks you select."),
      network.node, prices.node, field("Repost commission (%)", commission, "Share 1–50% of an attributed sale with the referrer.")],
    (data) => {
      const bps = hundredths(data.get("commission"), "a percentage");
      if (bps < 100 || bps > 5000) throw new Error("Enter a commission between 1% and 50%.");
      const changes = { commission_bps: bps, payout_address: data.get("payout_address").trim() };
      if (catalog.length) {
        changes.payment_chains = network.value();
        changes.subscription_amounts = prices.value();
      }
      return changes;
    });
}

async function withdrawalSettings(account) {
  const [catalog, policies] = await Promise.all([loadAssets(), api("/api/withdrawal-policies")]);
  const assets = catalog.filter((asset) => policies.some((policy) => policy.asset === asset.id));
  const earningsLink = link("/?view=earnings", "View earnings", "button", "wallet");
  if (!assets.length) return workspaceCard("Withdrawals", "This instance doesn’t have any withdrawal policies configured.",
    group("actions", earningsLink));
  const minimums = pricing.amounts(assets, account.withdrawal_minimums ?? [], {
    legend: "Personal withdrawal minimums",
    description: "Set a higher minimum in each token or leave it blank to use the platform minimum.",
  });
  const panel = accountSettingsForm(account, "Save withdrawal minimums", "Withdrawals", "Choose when balances become eligible for withdrawal.",
    [minimums.node], () => ({ withdrawal_minimums: minimums.value() }));
  panel.querySelector(".actions").append(earningsLink);
  return panel;
}

async function editPostPrices(post, slug) {
  const version = showModal("Post prices", element("p", "muted", "Loading your payment networks…"));
  try {
    const catalog = await loadAssets();
    if (!dialog.open || version !== modalVersion) return;
    const chains = selectedChains(me, catalog);
    if (!me.payout_address || !chains.length) {
      showModal("Post prices", element("p", "muted", "Choose a payout address and at least one accepted network in Settings."),
        link(settingsURL("payments"), "Open payment settings", "button primary"));
      return;
    }
    const prices = pricing.amounts(catalog, post.payment_amounts, {
      legend: "Unlock prices", description: "Saving replaces any previous prices. Leave every token blank to make this post free.",
    });
    prices.setChains(chains);
    const form = makeForm("Save post prices", [prices.node], async () => {
      await api(`${postAPI(slug)}/pricing`, "PUT", { payment_amounts: prices.value() });
      if (dialog.open && currentVersion === modalVersion) closeModal();
      notify("Post prices saved.");
      void render();
    });
    const currentVersion = showModal("Post prices", form);
  } catch (error) {
    if (dialog.open && version === modalVersion) showModal("Post prices unavailable", element("p", "form-error", error.message));
  }
}

async function earnings() {
  const header = heading("Earnings", "Your activity", "Review your earnings, request a payout, and track withdrawals.", true);
  if (!me) return ["Earnings", header, gate("Sign in to see earnings", "Your earnings and payout details are private.")];
  const [rows, paymentAssets, withdrawalData] = await Promise.all([
    api("/api/earnings"), loadAssets().catch(() => []), api("/api/withdrawals"),
  ]);
  const balance = group("page-form", window.RepostWithdrawals.panel({
    data: withdrawalData, catalog: paymentAssets, formatAmount: assetAmount, api, notify,
    showModal, closeModal, refresh: render,
  }));
  if (!rows.length) return ["Earnings", header, balance, empty("No earnings yet", "Completed sales that credit you will appear here.")];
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
  return ["Earnings", header, balance, element("h2", "section-heading", "Sales activity"), list];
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

function subscriptionButton(handle, primary = true) {
  return button("Subscribe · 30 days", () => void checkout("subscription", handle), { className: primary ? "button primary" : "button" });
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

async function checkout(kind, target) {
  if (!me) return auth("login", () => void checkout(kind, target));
  const title = kind === "post" ? "Unlock post" : "Subscribe";
  const version = showModal(title, element("p", "muted", "Checking available payment options…"));
  try {
    const query = new URLSearchParams({ kind, target });
    const choices = await api(`/api/checkout/options?${query}`);
    if (!dialog.open || version !== modalVersion) return;
    if (!choices.length) {
      showModal(title, element("p", "muted", "This author doesn’t have an available payment option for this purchase right now."));
      return;
    }
    const options = element("fieldset", "checkout-options");
    options.append(element("legend", "", "Choose a payment option"));
    for (const [index, quote] of choices.entries()) {
      const radio = input("radio", "asset", quote.id);
      radio.checked = index === 0;
      const row = element("label", "checkout-option");
      row.append(radio, group("checkout-option-text",
        element("strong", "", assetAmount(quote.amount, quote.id, choices).label),
        element("span", "hint", pricing.chainName(quote.chain))));
      options.append(row);
    }
    const form = makeForm("Get payment details", [options], async (data) => {
      const quote = choices.find((entry) => entry.id === data.get("asset"));
      if (!quote) throw new Error("Select a token and network.");
      const order = await api("/api/checkout", "POST", { kind, target, asset: quote.id, expected_amount: quote.amount });
      if (!dialog.open || formVersion !== modalVersion) return;
      payment(order, choices);
    });
    const formVersion = showModal(title, element("p", "", kind === "post"
      ? "Make a one-time payment to read this post."
      : `Read @${target}’s paid posts for 30 days. No automatic renewal.`), form);
  } catch (error) {
    if (dialog.open && version === modalVersion) showModal("Checkout unavailable", element("p", "form-error", error.message));
  }
}

function expiryDate(value) {
  const seconds = Number(value);
  const date = value != null && value !== "" && Number.isFinite(seconds) ? new Date(seconds * 1000) : new Date(value);
  return value == null || Number.isNaN(date.getTime()) ? null : date;
}

function payment(order, paymentAssets) {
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
  const copyAmount = button("Copy amount", () => void copy(assetAmount(order.amount, order.asset, paymentAssets).value));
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
    entries.get("chain").textContent = pricing.chainName(order.chain);
    entries.get("amount").textContent = assetAmount(order.amount, order.asset, paymentAssets).label;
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
  const [account, site] = await Promise.allSettled([api("/api/me"), api("/api/instance")]);
  if (account.status === "fulfilled") me = account.value;
  else notify(account.reason.message);
  if (site.status === "fulfilled" && site.value?.name) {
    instance = { ...instance, ...site.value };
    window.RepostAppearance.configure(instance);
    document.querySelector('meta[name="description"]')?.setAttribute("content", instance.description);
    if (instance.has_logo) {
      const favicon = document.querySelector('link[rel="icon"]');
      favicon?.setAttribute("href", "/static/instance-logo");
      favicon?.removeAttribute("type");
    }
  }
  await render();
}

void start();
