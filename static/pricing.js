(() => {
  "use strict";

  const names = new Map([
    ["eip155:1", "Ethereum"],
    ["eip155:8453", "Base"],
    ["eip155:137", "Polygon"],
    ["eip155:42161", "Arbitrum"],
    ["eip155:56", "BNB"],
    ["eip155:31337", "Anvil"],
  ]);
  const maxAmount = (1n << 128n) - 1n;
  const maxDigits = maxAmount.toString().length;
  let sequence = 0;

  function chainName(chain) {
    return names.get(chain) ?? chain;
  }

  function element(tag, className, text = "") {
    const node = document.createElement(tag);
    node.className = className;
    node.textContent = text;
    return node;
  }

  function fieldset(legend, description) {
    const node = element("fieldset", "pricing-control");
    node.append(element("legend", "pricing-legend", legend));
    if (description) {
      const help = element("p", "pricing-hint", description);
      help.id = `pricing-help-${++sequence}`;
      node.setAttribute("aria-describedby", help.id);
      node.append(help);
    }
    return node;
  }

  function groupByChain(catalog) {
    const groups = new Map();
    for (const asset of catalog) {
      if (!groups.has(asset.chain)) groups.set(asset.chain, []);
      groups.get(asset.chain).push(asset);
    }
    return groups;
  }

  function networks(catalog, selected) {
    const node = fieldset("Accepted networks", "Choose the networks you accept payments on.");
    const list = element("div", "pricing-network-list");
    const checked = new Set(selected);
    const controls = new Map();
    for (const chain of groupByChain(catalog).keys()) {
      const option = element("label", "pricing-network");
      const input = element("input", "");
      input.type = "checkbox";
      input.checked = checked.has(chain);
      option.append(input, element("span", "", chainName(chain)));
      list.append(option);
      controls.set(chain, input);
    }
    node.append(controls.size ? list : element("p", "pricing-empty", "No payment networks are available."));
    const value = () => [...controls].filter(([, input]) => input.checked).map(([chain]) => chain);
    return { node, value, onChange: (callback) => node.addEventListener("change", () => callback(value())) };
  }

  function displayAmount(units, decimals) {
    if (!units || !decimals) return units ?? "";
    const padded = units.padStart(decimals + 1, "0");
    const whole = padded.slice(0, -decimals);
    const fraction = padded.slice(-decimals).replace(/0+$/, "");
    return fraction ? `${whole}.${fraction}` : whole;
  }

  function parseAmount(raw, decimals) {
    const text = raw.trim();
    if (!text) return "";
    if (!/^(?:[0-9]+(?:\.[0-9]*)?|\.[0-9]+)$/.test(text)) {
      throw new Error("Enter a decimal amount using a period, with no signs or grouping separators.");
    }
    const [whole, fraction = ""] = text.split(".");
    const significantFraction = fraction.replace(/0+$/, "");
    if (significantFraction.length > decimals) {
      throw new Error(decimals === 0 ? "Enter a whole number of tokens."
        : `Use no more than ${decimals} decimal ${decimals === 1 ? "place" : "places"}.`);
    }
    const units = (whole + significantFraction.padEnd(decimals, "0")).replace(/^0+/, "");
    if (!units) throw new Error("Enter an amount greater than zero, or leave it blank.");
    if (units.length > maxDigits || BigInt(units) > maxAmount) {
      throw new Error("This amount exceeds the supported range.");
    }
    return units;
  }

  function amounts(catalog, current = [], {
    legend = "Token prices",
    description = "Enter an exact price in each token you want to accept. Leave a token blank to omit it.",
  } = {}) {
    const node = fieldset(legend, description);
    const list = element("div", "pricing-amount-list");
    const empty = element("p", "pricing-empty");
    empty.setAttribute("role", "status");
    const saved = new Map(current.map(({ asset, amount }) => [asset, amount]));
    const groups = new Map();
    for (const [chain, assets] of groupByChain(catalog)) {
      const group = element("fieldset", "pricing-chain");
      group.append(element("legend", "pricing-chain-name", chainName(chain)));
      const fields = element("div", "pricing-token-list");
      const entries = assets.map(({ id, label, decimals }) => {
        const row = element("div", "pricing-token");
        const name = element("label", "pricing-token-name", label);
        const input = element("input", "pricing-token-input");
        const error = element("span", "pricing-error");
        const identifier = `pricing-token-${++sequence}`;
        input.id = name.htmlFor = identifier;
        input.type = "text";
        input.inputMode = decimals === 0 ? "numeric" : "decimal";
        input.autocomplete = "off";
        input.spellcheck = false;
        input.value = displayAmount(saved.get(id), decimals);
        error.id = `${identifier}-error`;
        if (assets.some((asset) => asset.id !== id && asset.label === label)) {
          name.append(element("span", "pricing-token-id", id.slice(chain.length + 1)));
        }
        input.setAttribute("aria-describedby", error.id);
        row.append(name, input, error);
        fields.append(row);

        const read = () => {
          try {
            const amount = parseAmount(input.value, decimals);
            input.removeAttribute("aria-invalid");
            error.textContent = "";
            return { amount };
          } catch (failure) {
            input.setAttribute("aria-invalid", "true");
            error.textContent = failure.message;
            return { error: `${label} on ${chainName(chain)}: ${failure.message}` };
          }
        };
        input.addEventListener("blur", () => { if (!group.disabled) read(); });
        input.addEventListener("input", () => { if (error.textContent) read(); });
        return { id, read };
      });
      group.append(fields);
      list.append(group);
      groups.set(chain, { group, entries });
    }
    node.append(empty, list);

    function setChains(ids) {
      const enabled = new Set(ids);
      let visible = false;
      for (const [chain, { group }] of groups) {
        group.hidden = group.disabled = !enabled.has(chain);
        visible ||= !group.hidden;
      }
      empty.textContent = visible ? "" : groups.size
        ? "Choose an accepted network to set token prices."
        : "No supported payment tokens are available.";
    }

    function value() {
      const prices = [];
      let firstError;
      for (const { group, entries } of groups.values()) {
        if (group.disabled) continue;
        for (const { id, read } of entries) {
          const { amount, error } = read();
          if (error) firstError ??= error;
          else if (amount) prices.push({ asset: id, amount });
        }
      }
      if (firstError) throw new Error(firstError);
      return prices;
    }

    setChains(groups.keys());
    return { node, value, setChains };
  }

  window.RepostPricing = { networks, amounts, chainName };
})();
