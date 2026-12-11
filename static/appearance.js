(() => {
  const storageKey = "repost-appearance";
  const defaults = { theme: "system", accent: "terracotta", font: "editorial", textSize: "standard", density: "comfortable" };
  const choices = {
    theme: [["system", "System"], ["light", "Light"], ["dark", "Dark"]],
    accent: [
      ["terracotta", "Terracotta"], ["neutral", "Neutral"], ["blue", "Blue"],
      ["violet", "Violet"], ["teal", "Teal"], ["rose", "Rose"],
    ],
    font: [["editorial", "Editorial"], ["sans", "Sans serif"], ["serif", "Serif"], ["mono", "Monospace"]],
    textSize: [["standard", "Standard"], ["large", "Large"], ["extra-large", "Extra large"]],
    density: [["comfortable", "Comfortable"], ["compact", "Compact"]],
  };

  function read() {
    const result = { ...defaults };
    let saved;
    try {
      const legacyTheme = localStorage.getItem("repost-theme");
      if (legacyTheme === "light" || legacyTheme === "dark") result.theme = legacyTheme;
      saved = JSON.parse(localStorage.getItem(storageKey));
    } catch { /* Keep defaults or the previous theme if storage is unavailable or invalid. */ }
    for (const [key, options] of Object.entries(choices)) {
      if (options.some(([value]) => value === saved?.[key])) result[key] = saved[key];
    }
    return result;
  }

  let settings = read();
  let panelCount = 0;

  function apply() {
    const { dataset } = document.documentElement;
    if (settings.theme === "system") delete dataset.theme;
    else dataset.theme = settings.theme;
    dataset.accent = settings.accent;
    dataset.font = settings.font;
    dataset.textSize = settings.textSize;
    dataset.density = settings.density;
  }

  function configure(site) {
    const configured = { theme: site.default_theme, accent: site.default_accent,
      textSize: site.default_text_size, density: site.default_density };
    for (const [key, value] of Object.entries(configured)) {
      if (choices[key].some(([choice]) => choice === value)) defaults[key] = value;
    }
    settings = read();
    apply();
  }

  function save() {
    apply();
    try {
      localStorage.setItem(storageKey, JSON.stringify(settings));
      return true;
    } catch { return false; }
  }

  function element(tag, className, text) {
    const node = document.createElement(tag);
    if (className) node.className = className;
    if (text != null) node.textContent = text;
    return node;
  }

  function panel() {
    const id = `repost-appearance-${++panelCount}`;
    const root = element("section", "appearance workspace-card");
    root.setAttribute("aria-labelledby", id);
    const heading = element("h2", "appearance-heading", "Appearance");
    heading.id = id;
    const status = element("p", "appearance-status");
    status.setAttribute("role", "status");
    const controls = [];

    function group(key, title, description) {
      const field = element("fieldset", "appearance-group");
      const hint = element("p", "appearance-hint", description);
      hint.id = `${id}-${key}`;
      field.setAttribute("aria-describedby", hint.id);
      field.append(element("legend", "", title), hint);
      const options = element("div", "appearance-options");
      for (const [value, label] of choices[key]) {
        const option = element("label", "appearance-option");
        const input = element("input");
        input.type = "radio";
        input.name = `${id}-${key}`;
        input.value = value;
        input.checked = settings[key] === value;
        input.addEventListener("change", () => {
          if (!input.checked) return;
          settings[key] = value;
          status.textContent = save() ? "" : "Browser storage is unavailable. Changes apply to this page only.";
        });
        controls.push([key, input]);
        option.append(input);
        if (key === "accent") {
          const swatch = element("span", "appearance-swatch");
          swatch.dataset.accent = value;
          swatch.setAttribute("aria-hidden", "true");
          option.append(swatch);
        }
        if (key === "font") {
          const sample = element("span", "appearance-font-sample", "Aa");
          sample.dataset.sampleFont = value;
          sample.setAttribute("aria-hidden", "true");
          option.append(sample);
        }
        option.append(element("span", "", label));
        options.append(option);
      }
      field.append(options);
      return field;
    }

    const preview = element("div", "appearance-preview");
    preview.append(element("span", "eyebrow", "Live preview"),
      element("p", "", "A little room for good stories."),
      element("span", "hint", "The same type carries from the feed to the editor."));

    const reset = element("button", "button", "Reset appearance");
    reset.type = "button";
    reset.addEventListener("click", () => {
      settings = { ...defaults };
      const saved = save();
      for (const [key, input] of controls) input.checked = settings[key] === input.value;
      status.textContent = saved ? "Appearance restored to defaults."
        : "Defaults restored for this page. Browser storage is unavailable.";
    });
    const footer = element("div", "appearance-footer");
    footer.append(reset, status);

    const controlsPanel = element("div", "appearance-controls");
    controlsPanel.append(
      group("theme", "Theme", "System follows your device’s light or dark setting."),
      group("accent", "Accent color", "Used for links, buttons, and highlights."),
      group("font", "Font", "Editorial pairs serif reading and writing with a sans serif interface."),
      group("textSize", "Text size", "Adjust the size of text across Repost."),
      group("density", "Feed spacing", "Compact fits more posts on screen without shrinking the text."));
    root.append(heading, element("p", "workspace-description", "Changes apply immediately and are saved in this browser."),
      controlsPanel, preview, footer);
    return root;
  }

  window.RepostAppearance = { apply, configure, panel };
})();
