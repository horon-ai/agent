// Runs inside the page, in a world of its own: it sees the page's elements, and
// the page's scripts see nothing of it. The whole file is one function that takes
// the last mark given out before this document, so no mark ever names two things.
(function (last) {
  const NAME_CHARS = 120;
  const TEXT_CHARS = 600;
  const LINK_CHARS = 80;
  const OPTIONS = 12;

  const elements = new Map();
  const marks = new WeakMap();

  const mark = (element) => {
    let name = marks.get(element);
    if (!name) {
      name = `e${++last}`;
      marks.set(element, name);
      elements.set(name, new WeakRef(element));
    }
    return name;
  };

  const clip = (text, limit) => (text.length > limit ? `${text.slice(0, limit - 1)}…` : text);
  const squeeze = (text, limit) => clip(text.replace(/\s+/g, " ").trim(), limit);

  const IGNORED = new Set(["script", "style", "noscript", "template", "head", "meta", "link", "canvas", "svg", "video", "audio", "object"]);
  const USABLE = new Set([
    "button", "checkbox", "combobox", "link", "listbox", "menuitem", "menuitemcheckbox", "menuitemradio", "option", "radio",
    "searchbox", "slider", "spinbutton", "switch", "tab", "textbox", "treeitem",
  ]);
  const FIELDS = "input:not([type=hidden]),select,textarea";
  const INSIDE = `a[href],button,summary,${FIELDS},[role=button],[role=link],[role=checkbox],[role=radio],[role=switch],[role=tab],[role=menuitem],[role=option],[role=treeitem],[role=textbox],[role=combobox]`;
  // Fields whose value a person picks instead of typing, and how it is written.
  const PICKED = {
    color: "#ff8800",
    date: "2026-12-24",
    "datetime-local": "2026-12-24T09:30",
    month: "2026-12",
    range: "50",
    time: "09:30",
    week: "2026-W52",
  };
  const UNTYPED = new Set(["button", "checkbox", "file", "image", "radio", "reset", "submit"]);

  const styleOf = (element) => element.ownerDocument.defaultView.getComputedStyle(element);
  // `display: contents` has no box of its own, and what it holds is shown.
  const shown = (element, style) => style.display === "contents" || (style.display !== "none" && element.checkVisibility());
  const children = (node) => {
    if (node.shadowRoot) return node.shadowRoot.childNodes;
    if (node.localName === "slot") {
      const assigned = node.assignedNodes({ flatten: true });
      return assigned.length ? assigned : node.childNodes;
    }
    return node.childNodes;
  };

  /** The text a person reads in an element, without the values of its fields. */
  const textOf = (element, limit) => {
    let text = "";
    const walk = (node) => {
      for (const child of children(node)) {
        if (text.length > limit * 4) return;
        if (child.nodeType === Node.TEXT_NODE) {
          text += child.data;
        } else if (child.nodeType === Node.ELEMENT_NODE) {
          if (child.localName === "img" || child.localName === "svg") {
            text += ` ${child.getAttribute("alt") || child.getAttribute("aria-label") || child.querySelector("title")?.textContent || ""} `;
            continue;
          }
          if (IGNORED.has(child.localName) || child.matches("select,textarea") || child.getAttribute("aria-hidden") === "true") continue;
          const style = styleOf(child);
          if (!shown(child, style)) continue;
          const apart = !style.display.startsWith("inline");
          if (apart) text += " ";
          walk(child);
          if (apart) text += " ";
        }
      }
    };
    walk(element);
    return squeeze(text, limit);
  };

  const roleOf = (element) => {
    const given = (element.getAttribute("role") || "").trim().split(/\s+/)[0];
    if (given && given !== "none" && given !== "presentation") return given;
    switch (element.localName) {
      case "a":
        return element.hasAttribute("href") ? "link" : "";
      case "button":
      case "summary":
        return "button";
      case "textarea":
        return "textbox";
      case "select":
        return "select";
      case "input":
        if (["button", "submit", "reset", "image"].includes(element.type)) return "button";
        return element.type === "text" ? "textbox" : element.type;
      default:
        return "";
    }
  };

  const nameOf = (element, role) => {
    const named = (element.getAttribute("aria-labelledby") || "")
      .split(/\s+/)
      .map((id) => (id ? element.getRootNode().getElementById?.(id)?.textContent || "" : ""))
      .join(" ");
    const labels = [...(element.labels || [])].map((label) => textOf(label, NAME_CHARS)).join(" ");
    const field = element.matches(FIELDS);
    const candidates = [
      named,
      element.getAttribute("aria-label"),
      labels,
      field && role === "button" ? element.value || element.alt || element.type : "",
      field ? "" : textOf(element, NAME_CHARS),
      element.getAttribute("alt"),
      element.getAttribute("title"),
      element.getAttribute("placeholder"),
      element.getAttribute("name"),
    ];
    return squeeze(candidates.find((text) => text?.trim()) || "", NAME_CHARS);
  };

  const isOff = (element) => element.disabled === true || element.closest("[aria-disabled=true],fieldset:disabled") !== null;

  const stateOf = (element, role) => {
    const state = [];
    if (element.localName === "select") {
      const options = [...element.options].map((option) => squeeze(option.label, 40));
      const chosen = [...element.selectedOptions].map((option) => squeeze(option.label, 40));
      const more = options.length > OPTIONS ? `, and ${options.length - OPTIONS} more` : "";
      state.push(`= "${chosen.join('", "')}" of ${options.slice(0, OPTIONS).join(" | ")}${more}`);
    } else if (element.matches("input,textarea") && !UNTYPED.has(element.type)) {
      if (element.value) state.push(element.type === "password" ? "= (hidden)" : `= "${squeeze(element.value, NAME_CHARS)}"`);
    } else if (element.type === "file" && element.files?.length) {
      state.push(`= "${squeeze([...element.files].map((file) => file.name).join(", "), NAME_CHARS)}"`);
    } else if (element.isContentEditable) {
      state.push("editable");
    }
    const flag = (name) => element.getAttribute(`aria-${name}`);
    const checked = element.matches("input[type=checkbox],input[type=radio]") ? String(element.checked) : flag("checked");
    if (checked && checked !== "false") state.push(checked === "mixed" ? "partly checked" : "checked");
    if (flag("selected") === "true" || (flag("current") && flag("current") !== "false")) state.push("current");
    if (flag("pressed") === "true") state.push("pressed");
    const open = element.localName === "summary" ? String(element.parentElement?.open === true) : flag("expanded");
    if (open === "true") state.push("open");
    if (open === "false") state.push("closed");
    if (flag("invalid") === "true") state.push("invalid");
    if (isOff(element)) state.push("disabled");
    if (role === "link" && element.href) {
      const url = String(element.href.baseVal ?? element.href);
      const own = `${location.origin}/`;
      const short = url.startsWith(own) && location.origin !== "null" ? url.slice(own.length - 1) : url;
      if (!/^javascript:/i.test(url)) state.push(`→ ${squeeze(short, LINK_CHARS)}`);
    }
    return state.length ? ` ${state.join(" ")}` : "";
  };

  /** The page as lines: its text in reading order, and a mark on what can be used. */
  const look = (target, limit) => {
    const lines = [];
    let size = 0;
    let dropped = 0;
    let text = "";
    // Whether `text` came from where line breaks and indents are shown.
    let kept = false;
    // A part that was asked for is shown whole.
    const cut = target ? limit : TEXT_CHARS;
    const put = (line) => {
      if (dropped || size + line.length > limit) {
        dropped += 1;
        return;
      }
      size += line.length + 1;
      lines.push(line);
    };
    const flush = (prefix = "") => {
      const line = text.replace(/( \| )+$/, "");
      const flat = kept ? clip(line.trimEnd(), cut) : squeeze(line, cut);
      text = "";
      kept = false;
      if (flat && flat !== "|") put(prefix + flat);
    };

    const visit = (node, quiet) => {
      if (node.nodeType === Node.TEXT_NODE) {
        const style = styleOf(node.parentElement || document.body);
        if (quiet || style.visibility !== "visible") return;
        if (!/^(pre|break-spaces)/.test(style.whiteSpace)) {
          text += node.data;
          return;
        }
        for (const [index, line] of node.data.split("\n").entries()) {
          if (index) flush();
          kept ||= !text.trim();
          text += line;
        }
        return;
      }
      if (node.nodeType !== Node.ELEMENT_NODE) return;
      const kind = node.localName;
      if (kind === "br") {
        flush();
        return;
      }
      if (kind === "img" || (kind === "svg" && node.getAttribute("role") === "img")) {
        const alt = nameOf(node, "");
        if (alt && shown(node, styleOf(node))) {
          flush();
          put(`image "${alt}"`);
        }
        return;
      }
      if (IGNORED.has(kind) || node.getAttribute("aria-hidden") === "true") return;
      const style = styleOf(node);
      if (!shown(node, style)) return;
      if (kind === "iframe" || kind === "frame") {
        flush();
        const title = squeeze(node.title || node.name || "", NAME_CHARS);
        const inside = node.contentDocument?.body;
        put(`frame "${title}"${inside ? "" : ` from ${squeeze(node.src, LINK_CHARS)}, which cannot be read here`}`);
        if (inside) visit(inside, false);
        flush();
        return;
      }

      const control = kind === "label" ? node.control : null;
      const seen = control !== null && shown(control, styleOf(control));
      if (control && !seen && [...node.querySelectorAll(INSIDE)].every((inside) => inside === control)) {
        // A styled switch: the field itself is hidden and its label is pressed.
        flush();
        put(`${roleOf(control)} "${textOf(node, NAME_CHARS)}" [${mark(node)}]${stateOf(control, "")}`);
        return;
      }

      const role = roleOf(node);
      const visible = style.visibility === "visible";
      const editable = node.isContentEditable && !node.parentElement?.isContentEditable;
      const field = node.matches(FIELDS);
      // Nothing says that these can be used, except that they behave so.
      const hinted =
        (node.hasAttribute("tabindex") && node.tabIndex >= 0) ||
        node.hasAttribute("onclick") ||
        (style.cursor === "pointer" && kind !== "label" && node.parentElement && styleOf(node.parentElement).cursor !== "pointer");
      if (visible && (USABLE.has(role) || field || editable || hinted)) {
        const holds = !field && !editable && node.querySelector(INSIDE) !== null;
        const said = field ? "" : textOf(node, NAME_CHARS + 1);
        const whole = !holds && said.length <= NAME_CHARS;
        if (whole || USABLE.has(role)) {
          flush();
          const name = whole ? nameOf(node, role) : squeeze(node.getAttribute("aria-label") || "", NAME_CHARS);
          put(`${role || (editable ? "textbox" : "clickable")}${name ? ` "${name}"` : ""} [${mark(node)}]${stateOf(node, role)}`);
          if (whole) return;
        }
      }

      const heading = /^h[1-6]$/.test(kind) ? Number(kind[1]) : role === "heading" ? Number(node.getAttribute("aria-level")) || 2 : 0;
      const cell = kind === "td" || kind === "th" || role === "cell" || role === "gridcell";
      const inline = cell || style.display.startsWith("inline") || style.display === "contents";
      if (!inline) flush();
      if (cell && text.trim()) text += " | ";
      if (["dialog", "alertdialog", "alert"].includes(role) || kind === "dialog") {
        const name = squeeze(node.getAttribute("aria-label") || "", NAME_CHARS);
        put(`${role || "dialog"}${name ? ` "${name}"` : ""}:`);
      }
      // The field shows the label as its name.
      const labels = quiet || seen;
      for (const child of children(node)) visit(child, labels);
      if (!inline) flush(heading ? `${"#".repeat(Math.min(heading, 6))} ` : kind === "li" ? "- " : "");
    };

    const start = target ? find(target) : document.body;
    if (start) visit(start, false);
    flush();
    return { text: lines.join("\n"), dropped, last, url: location.href, title: document.title };
  };

  const find = (target) => {
    if (/^e\d+$/.test(target)) {
      const element = elements.get(target)?.deref();
      if (element?.isConnected) return element;
      throw new Error(`${target} is no longer on the page; use look for the current marks`);
    }
    let found;
    try {
      found = [...document.querySelectorAll(target)];
    } catch {
      throw new Error(`"${target}" is neither a mark such as e12 nor a CSS selector`);
    }
    if (!found.length) throw new Error(`nothing on the page matches "${target}"`);
    return found.find((element) => shown(element, styleOf(element))) || found[0];
  };

  const describe = (element) => {
    const names = [...element.classList].slice(0, 2).map((name) => `.${name}`);
    const said = textOf(element, 40);
    return `<${element.localName}${element.id ? `#${element.id}` : ""}${names.join("")}>${said ? ` "${said}"` : ""}`;
  };

  const boxOf = (element) => [...element.getClientRects()].find((box) => box.width > 0 && box.height > 0);

  const intoView = (element) => {
    const view = element.ownerDocument.defaultView;
    const box = boxOf(element);
    if (!box) return;
    const inside = box.top >= 0 && box.left >= 0 && box.bottom <= view.innerHeight && box.right <= view.innerWidth;
    if (!inside || view !== globalThis) element.scrollIntoView({ block: "center", inline: "center", behavior: "instant" });
  };

  /** Where a frame's own coordinates begin in the window. */
  const origin = (element) => {
    let [x, y] = [0, 0];
    for (let frame = element.ownerDocument.defaultView.frameElement; frame; frame = frame.ownerDocument.defaultView.frameElement) {
      const box = frame.getBoundingClientRect();
      x += box.left + frame.clientLeft;
      y += box.top + frame.clientTop;
    }
    return { x, y };
  };

  /** The point of the window to press for an element, checked to reach it. */
  const point = (target) => {
    const element = find(target);
    if (element.localName === "option") throw new Error("use select with the list and the option's text");
    if (isOff(element)) throw new Error(`${target} is disabled`);
    // A checkbox is often hidden behind its label.
    const aim = [element, ...(element.labels || [])].find(boxOf);
    if (!aim) throw new Error(`${target} is not visible`);
    intoView(aim);
    const box = boxOf(aim);
    const view = aim.ownerDocument.defaultView;
    const middle = (from, to, end) => (Math.max(from, 0) + Math.min(to, end)) / 2;
    const [x, y] = [middle(box.left, box.right, view.innerWidth), middle(box.top, box.bottom, view.innerHeight)];
    const hit = aim.getRootNode().elementFromPoint(x, y);
    const reaches = !hit || aim.contains(hit) || hit.contains(aim) || hit.closest("label")?.control === element;
    if (!reaches) throw new Error(`${target} is covered by ${describe(hit)}`);
    const start = origin(aim);
    return { x: start.x + x, y: start.y + y };
  };

  const changed = (element) => {
    element.dispatchEvent(new Event("input", { bubbles: true, composed: true }));
    element.dispatchEvent(new Event("change", { bubbles: true }));
  };

  /**
   * Make a field ready for text that the caller types now. True when the value
   * is there already.
   */
  const field = (target, text, keep) => {
    const found = find(target);
    const element = found.matches(FIELDS) || found.isContentEditable ? found : found.querySelector(`${FIELDS},[contenteditable]`) || found;
    if (element.localName === "select") throw new Error(`${target} is a list; use select`);
    if (UNTYPED.has(element.type)) throw new Error(`${target} is a ${element.type}, which takes no text`);
    if (isOff(element) || element.readOnly) throw new Error(`${target} cannot be changed`);
    intoView(element);
    element.focus({ preventScroll: true });
    if (element.getRootNode().activeElement !== element) throw new Error(`${target} takes no text`);
    const example = PICKED[element.type];
    if (example) {
      const before = element.value;
      element.value = text;
      if (element.value !== text) {
        element.value = before;
        throw new Error(`${target} is a ${element.type} field and refused "${text}"; it takes values such as ${example}`);
      }
      changed(element);
      return true;
    }
    if (element.isContentEditable) {
      const selection = element.ownerDocument.defaultView.getSelection();
      selection.selectAllChildren(element);
      if (keep) selection.collapseToEnd();
    } else if (!keep) {
      element.select();
    } else {
      // An email or number field has no selection of its own to set.
      element.ownerDocument.defaultView.getSelection().modify("move", "forward", "documentboundary");
    }
    return false;
  };

  const select = (target, wanted) => {
    const element = find(target);
    if (element.localName !== "select") throw new Error(`${target} is not a list of its own; click it, then click the option`);
    if (isOff(element)) throw new Error(`${target} is disabled`);
    const options = [...element.options];
    const lower = wanted.trim().toLowerCase();
    const option =
      options.find((option) => option.label.trim() === wanted.trim() || option.value === wanted) ||
      options.find((option) => option.label.toLowerCase().includes(lower));
    if (!option) throw new Error(`${target} has no option "${wanted}"`);
    if (option.disabled) throw new Error(`the option "${squeeze(option.label, NAME_CHARS)}" is disabled`);
    element.focus({ preventScroll: true });
    option.selected = true;
    changed(element);
    return squeeze(option.label, NAME_CHARS);
  };

  const scroll = (target, where) => {
    if (target) {
      find(target).scrollIntoView({ block: "center", inline: "nearest", behavior: "instant" });
      return "";
    }
    let area = document.elementFromPoint(innerWidth / 2, innerHeight / 2);
    while (area && !(area.scrollHeight > area.clientHeight + 1 && /auto|scroll/.test(styleOf(area).overflowY))) area = area.parentElement;
    area ||= document.scrollingElement || document.documentElement;
    const step = area.clientHeight * 0.85;
    const top = { up: area.scrollTop - step, down: area.scrollTop + step, top: 0, bottom: area.scrollHeight }[where];
    area.scrollTo({ top, behavior: "instant" });
    return `${Math.round(area.scrollTop + area.clientHeight)} of ${area.scrollHeight} pixels seen`;
  };

  const box = (target) => {
    const element = find(target);
    intoView(element);
    const own = element.getBoundingClientRect();
    if (!own.width || !own.height) throw new Error(`${target} is not visible`);
    const start = origin(element);
    return { x: start.x + own.left + scrollX, y: start.y + own.top + scrollY, width: own.width, height: own.height };
  };

  const has = (target, text) => {
    if (text) return textOf(document.body, Number.MAX_SAFE_INTEGER / 8).toLowerCase().includes(squeeze(text, 1000).toLowerCase());
    try {
      const element = find(target);
      return shown(element, styleOf(element));
    } catch (error) {
      if (/neither a mark/.test(error.message)) throw error;
      return false;
    }
  };

  /** Resolves once the document is loaded and has been still for `quiet` ms. */
  const settled = (quiet, limit) =>
    new Promise((done) => {
      let timer;
      const watch = new MutationObserver(() => again());
      const finish = () => {
        watch.disconnect();
        clearTimeout(timer);
        clearTimeout(end);
        removeEventListener("load", again);
        done(document.readyState === "complete");
      };
      const again = () => {
        clearTimeout(timer);
        if (document.readyState === "complete") timer = setTimeout(finish, quiet);
      };
      const end = setTimeout(finish, limit);
      addEventListener("load", again);
      watch.observe(document, { subtree: true, childList: true, attributes: true, characterData: true });
      again();
    });

  const actions = { look, point, field, select, scroll, box, has, settled };
  globalThis.horonPage = async (action, ...values) => {
    try {
      return { ok: await actions[action](...values) };
    } catch (error) {
      return { error: String(error?.message ?? error) };
    }
  };
})
