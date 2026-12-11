(() => {
  "use strict";

  const endpoint = "/api/withdrawals";
  const dates = new Intl.DateTimeFormat(undefined, { dateStyle: "medium", timeStyle: "short" });
  const feeNote = "The service fee and estimated network fee are both deducted in the payout token, including ERC-20 tokens.";
  let submitting = false;

  function element(tag, className, text) {
    const node = document.createElement(tag);
    if (className) node.className = className;
    if (text != null) node.textContent = text;
    return node;
  }

  function button(text, onClick, primary = false) {
    const node = element("button", primary ? "button primary" : "button", text);
    node.type = "button";
    node.addEventListener("click", onClick);
    return node;
  }

  function details(entries) {
    const list = element("dl", "order-details withdrawal-details");
    for (const [label, value, className] of entries) {
      const row = element("div");
      row.append(element("dt", "", label), element("dd", className, value));
      list.append(row);
    }
    return list;
  }

  function assetName(id, catalog) {
    const asset = catalog.find((entry) => entry.id === id);
    if (!asset) return id;
    const network = window.RepostPricing?.chainName(asset.chain) ?? asset.chain;
    const duplicate = catalog.some((entry) => entry.id !== id && entry.chain === asset.chain && entry.label === asset.label);
    return `${asset.label} · ${network}${duplicate ? ` · ${id.slice(asset.chain.length + 1)}` : ""}`;
  }

  function statusLabel(status) {
    const text = String(status || "unknown").replace(/[_-]/g, " ");
    return text[0].toUpperCase() + text.slice(1);
  }

  function timestamp(value) {
    const date = /^\d+$/.test(value) ? new Date(Number(value) * 1000) : new Date(value);
    if (value == null || Number.isNaN(date.getTime())) return element("span", "muted", "Date unavailable");
    const time = element("time", "muted", dates.format(date));
    time.dateTime = date.toISOString();
    return time;
  }

  function panel({ data, catalog, formatAmount, api, notify, showModal, closeModal, refresh }) {
    const node = element("section", "withdrawals");
    const settings = element("a", "withdrawal-settings", "Settings");
    settings.href = "/?view=settings";
    settings.dataset.route = "";
    const policy = element("p", "muted", "Withdrawals are never sent automatically. Authors can set a higher minimum in ");
    policy.append(settings, ".");
    node.append(element("h2", "withdrawal-title", "Withdrawals"), policy, element("p", "muted", feeNote));

    const amount = (units, asset) => units == null ? "Unavailable" : formatAmount(units, asset, catalog).label;
    const actions = [];

    function confirm(balance) {
      if (submitting) {
        notify("A withdrawal request is already being submitted.");
        return;
      }
      const { asset, payout_address, available, net } = balance;
      const quote = details([
        ["Payout token", assetName(asset, catalog)],
        ["Payout address", payout_address, "order-address"],
        ...quoteRows(balance, available),
      ]);
      const error = element("p", "form-error");
      error.setAttribute("role", "alert");
      const cancel = button("Cancel", closeModal);
      const confirmButton = button("Confirm request", async () => {
        if (submitting || confirmButton.disabled) return;
        submitting = true;
        confirmButton.disabled = true;
        confirmButton.textContent = "Submitting…";
        actions.forEach((action) => { action.disabled = true; });
        const modalActive = () => Boolean(confirmButton.closest("dialog")?.open);
        try {
          await api(endpoint, "POST", { asset, payout_address, expected_gross: available, expected_net: net });
          if (modalActive()) closeModal();
          notify("Withdrawal requested. Check your request history for its status.");
        } catch (failure) {
          const message = failure.message || "Couldn’t confirm the withdrawal request.";
          confirmButton.textContent = "Request not confirmed";
          if (modalActive()) {
            error.textContent = `${message} Check your refreshed balance and request history before trying again.`;
            cancel.textContent = "Close";
          } else {
            notify(message);
          }
        } finally {
          try {
            await refresh();
          } catch {
            notify("Couldn’t refresh withdrawals. Reload the page before requesting again.");
          } finally {
            submitting = false;
          }
        }
      }, true);
      const controls = element("div", "actions withdrawal-actions");
      controls.append(cancel, confirmButton);
      showModal("Confirm withdrawal", element("p", "", "Review the payout address and amounts before submitting your request."),
        quote, element("p", "muted", feeNote), error, controls);
    }

    function quoteRows(row, gross, { quoted = true, grossLabel = "Gross amount" } = {}) {
      const { asset, service_fee_bps, service_fee, network_fee, net } = row;
      const rate = service_fee_bps == null ? "" : ` (${service_fee_bps / 100}%)`;
      return [
        [grossLabel, amount(gross, asset)],
        [`Service fee${rate}`, amount(service_fee, asset)],
        [quoted ? "Estimated network fee" : "Network fee", amount(network_fee, asset)],
        ["Net payout", amount(net, asset), "withdrawal-net"],
      ];
    }

    if (data.balances.length) {
      const balances = element("ul", "withdrawal-list");
      for (const balance of data.balances) {
        const { asset, payout_address, minimum, available, net, eligible } = balance;
        const item = element("li", "withdrawal-card");
        const canRequest = eligible && payout_address && minimum != null && net != null;
        const status = canRequest ? "Eligible to request" : !payout_address ? "No payout address"
          : minimum == null ? "Withdrawals unavailable for this token" : "Not eligible to request yet";
        item.append(element("h3", "", assetName(asset, catalog)),
          element("p", canRequest ? "order-status" : "muted", status),
          details([
            ["Payout address", payout_address ?? "Unavailable", "order-address"],
            ["Minimum withdrawal", minimum == null ? "Unavailable" : amount(minimum, asset)],
            ...quoteRows(balance, available, { grossLabel: "Available balance (gross)" }),
          ]));
        if (canRequest) {
          const action = button("Request withdrawal", () => confirm(balance), true);
          actions.push(action);
          item.append(action);
        }
        balances.append(item);
      }
      node.append(balances);
    } else {
      node.append(element("p", "muted", "No balances available to withdraw yet."));
    }

    node.append(element("h3", "withdrawal-history-title", "Request history"));
    if (data.requests.length) {
      const history = element("ul", "withdrawal-list");
      for (const request of data.requests) {
        const { asset, id, payout_address, gross, status, created_at, tx_hash } = request;
        const item = element("li", "withdrawal-card");
        item.append(element("h4", "", assetName(asset, catalog)), element("p", "order-status", statusLabel(status)),
          timestamp(created_at), details([
            ["Request ID", id, "order-address"],
            ["Payout address", payout_address ?? "Unavailable", "order-address"],
            ...quoteRows(request, gross, { quoted: false }),
            ["Transaction hash", tx_hash || "Not available", "order-address"],
          ]));
        history.append(item);
      }
      node.append(history);
    } else {
      node.append(element("p", "muted", "No withdrawal requests yet."));
    }
    return node;
  }

  window.RepostWithdrawals = { panel };
})();
