"use strict";

(() => {
  const token = /^[A-Za-z0-9_-]+$/;
  const imageFile = /\.(?:apng|avif|gif|jpe?g|png|webp)$/i;
  const videoFile = /\.(?:m4v|mp4|ogv|webm)$/i;
  const serviceFile = (provider, url) => ({ type: "link", provider, url: url.href });
  const frame = (provider, url, cloud = false) => ({ type: "iframe", provider, url, cloud });

  function match(url) {
    if (url.protocol !== "https:" || url.username || url.password || url.port) return;
    const host = url.hostname;
    if (host === "youtu.be" || ["youtube.com", "www.youtube.com", "m.youtube.com"].includes(host)) {
      const id = host === "youtu.be" ? /^\/([^/]+)\/?$/.exec(url.pathname)?.[1]
        : url.pathname === "/watch" ? url.searchParams.get("v")
          : /^\/(?:shorts|embed)\/([^/]+)\/?$/.exec(url.pathname)?.[1];
      if (id?.length === 11 && token.test(id)) {
        return frame("YouTube", `https://www.youtube-nocookie.com/embed/${id}`);
      }
    }
    if (["vimeo.com", "www.vimeo.com", "player.vimeo.com"].includes(host)) {
      const id = /^\/(?:video\/)?(\d+)\/?$/.exec(url.pathname)?.[1];
      if (id) return frame("Vimeo", `https://player.vimeo.com/video/${id}`);
    }
    if (host === "i.imgur.com" || ["filedn.com", "filedn.eu"].includes(host)) {
      const cloud = host !== "i.imgur.com";
      const provider = cloud ? "pCloud" : "Imgur";
      if (imageFile.test(url.pathname)) return { type: "img", provider, url: url.href, cloud };
      if (videoFile.test(url.pathname)) return { type: "video", provider, url: url.href, cloud };
    }
    if (host === "images.unsplash.com" && /^\/photo-[A-Za-z0-9-]+$/.test(url.pathname)) {
      return { type: "img", provider: "Unsplash", url: url.href };
    }
    if (host === "mega.nz" || host === "mega.io") {
      const id = /^\/(?:file|embed)\/([A-Za-z0-9_-]{8})\/?$/.exec(url.pathname)?.[1];
      const key = url.hash.slice(1);
      if (id && key.length === 43 && token.test(key)) {
        return frame("MEGA", `https://mega.nz/embed/${id}#${key}`, true);
      }
      if (/^\/(?:file|folder)\/[A-Za-z0-9_-]{8}\/?$/.test(url.pathname)) return serviceFile("MEGA", url);
    }
    if (host === "drive.google.com") {
      const id = /^\/file\/d\/([A-Za-z0-9_-]+)(?:\/(?:view|preview))?\/?$/.exec(url.pathname)?.[1]
        ?? (["/open", "/uc"].includes(url.pathname) ? url.searchParams.get("id") : null);
      if (id && id.length <= 128 && token.test(id)) {
        const preview = new URL(`https://drive.google.com/file/d/${id}/preview`);
        const key = url.searchParams.get("resourcekey");
        if (key?.length <= 128 && token.test(key)) preview.searchParams.set("resourcekey", key);
        return frame("Google Drive", preview.href, true);
      }
    }
    if (host === "onedrive.live.com") {
      if (/^\/embed\/?$/.test(url.pathname)) {
        const preview = new URL("https://onedrive.live.com/embed");
        for (const [name, param] of url.searchParams) {
          const key = name.toLowerCase();
          if (["resid", "authkey", "cid"].includes(key) && /^[A-Za-z0-9!_.-]{1,128}$/.test(param)) {
            preview.searchParams.set(key, param);
          }
        }
        if (preview.searchParams.has("resid")) return frame("OneDrive", preview.href, true);
      }
      if (url.searchParams.has("id") || url.searchParams.has("resid")) return serviceFile("OneDrive", url);
    }
    if (host === "1drv.ms" && url.pathname.length > 1) return serviceFile("OneDrive", url);
    // Public shares on these services prohibit framing. Keep their viewer
    // accessible as a card; don't fetch or decrypt the file on an author's behalf.
    if (host === "drive.proton.me" && /^\/urls\/[A-Za-z0-9_-]+\/?$/.test(url.pathname)) {
      return serviceFile("Proton Drive", url);
    }
    if (["u.pcloud.link", "e.pcloud.link", "my.pcloud.com", "e.pcloud.com"].includes(host)
        && url.pathname === "/publink/show" && url.searchParams.has("code")) {
      return serviceFile("pCloud", url);
    }
  }

  function element(tag, className, text) {
    const node = document.createElement(tag);
    node.className = className;
    if (text) node.textContent = text;
    return node;
  }

  function mediaNode(media) {
    const node = element(media.type, "embed");
    if (media.type === "iframe") {
      node.title = `${media.provider} preview`;
      node.loading = "lazy";
      node.referrerPolicy = media.provider === "YouTube" ? "strict-origin-when-cross-origin" : "no-referrer";
      node.setAttribute("sandbox", "allow-scripts allow-same-origin allow-presentation");
      node.allow = "fullscreen; encrypted-media; picture-in-picture";
      node.allowFullscreen = true;
    } else if (media.type === "img") {
      node.alt = `Image shared from ${media.provider}`;
      node.loading = "lazy";
      node.referrerPolicy = "no-referrer";
    } else {
      node.controls = true;
      node.playsInline = true;
      node.preload = "none";
    }
    node.src = media.url;
    return node;
  }

  function render(media, source) {
    if (!media.cloud && media.type !== "link") return mediaNode(media);
    const card = element("figure", "media-card");
    const controls = element("figcaption", "media-card-controls");
    controls.append(element("strong", "", media.provider));
    const open = element("a", "button quiet", `Open in ${media.provider}`);
    open.href = source;
    open.target = "_blank";
    open.rel = "noopener noreferrer nofollow ugc";
    if (media.type !== "link") {
      const load = element("button", "button", "Load preview");
      load.type = "button";
      load.addEventListener("click", () => {
        const view = mediaNode(media);
        view.tabIndex = 0;
        card.prepend(view);
        load.remove();
        view.focus({ preventScroll: true });
      }, { once: true });
      controls.append(load);
    }
    controls.append(open);
    card.append(controls);
    return card;
  }

  window.RepostMedia = { match, render };
})();
