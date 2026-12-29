/* ==========================================================================
   DualSense Mouse — interface localization engine (RU source -> EN UI)
   0.2.10-beta-rc9.1

   The application markup and dynamic strings stay Russian as the source
   language (existing configs, tests and docs are unchanged). When the user
   selects English (`app.ui_lang = "en"`), this engine translates static DOM
   text nodes and user-visible attributes with the dictionary from
   i18n-en.js and keeps dynamic UI updates translated through a
   MutationObserver. Switching back to Russian restores the original text.

   Supported attributes: title, aria-label, placeholder, alt.
   No external dependencies, no network access, no eval.
   ========================================================================== */
(function () {
  'use strict';

  var dict = (window.DSM_I18N_EN && typeof window.DSM_I18N_EN === 'object') ? window.DSM_I18N_EN : {};
  var rawPatterns = Array.isArray(window.DSM_I18N_PATTERNS) ? window.DSM_I18N_PATTERNS : [];
  var patterns = [];
  for (var pi = 0; pi < rawPatterns.length; pi++) {
    try { patterns.push([new RegExp(rawPatterns[pi][0]), rawPatterns[pi][1]]); } catch (_) { /* skip bad rule */ }
  }

  var ATTRS = ['title', 'aria-label', 'placeholder', 'alt'];
  var SKIP_TAGS = { SCRIPT: 1, STYLE: 1, NOSCRIPT: 1 };
  var lang = 'ru';
  var observer = null;
  var textState = new WeakMap();
  var attrState = new WeakMap();

  function norm(s) {
    return String(s).replace(/\s+/g, ' ').trim();
  }

  function translateCore(core) {
    var key = norm(core);
    if (!key) return core;
    if (Object.prototype.hasOwnProperty.call(dict, key)) return dict[key];
    // RC9.6: up to 3 passes so a partially translated composite (e.g. an old
    // generic "Активный профиль: …" pattern) is picked up by a more specific
    // dynamic rule (profile names, counts, versions, …).
    var cur = core;
    for (var pass = 0; pass < 3; pass++) {
      var changed = false;
      for (var i = 0; i < patterns.length; i++) {
        if (patterns[i][0].test(cur)) {
          var next = cur.replace(patterns[i][0], patterns[i][1]);
          if (next !== cur) {
            cur = next;
            changed = true;
          }
          break;
        }
      }
      if (!changed) break;
      var nk = norm(cur);
      if (Object.prototype.hasOwnProperty.call(dict, nk)) {
        cur = dict[nk];
        break;
      }
    }
    return cur;
  }

  function translateTextValue(value) {
    var s = String(value);
    var m = /^(\s*)([\s\S]*?)(\s*)$/.exec(s);
    if (!m || !m[2]) return s;
    var out = translateCore(m[2]);
    return out === m[2] ? s : m[1] + out + m[3];
  }

  function applyText(node) {
    if (!node || node.nodeType !== 3) return;
    var cur = node.nodeValue;
    var st = textState.get(node);
    if (!st) {
      st = { ru: cur, last: cur };
      textState.set(node, st);
    } else if (cur !== st.last) {
      st.ru = cur;
      st.last = cur;
    }
    var out = lang === 'en' ? translateTextValue(st.ru) : st.ru;
    if (out !== cur) {
      st.last = out;
      node.nodeValue = out;
    }
  }

  function applyAttr(el, attr) {
    if (!el || el.nodeType !== 1 || !attr || !el.hasAttribute(attr)) return;
    var cur = el.getAttribute(attr);
    var perEl = attrState.get(el);
    if (!perEl) {
      perEl = {};
      attrState.set(el, perEl);
    }
    var st = perEl[attr];
    if (!st) {
      st = { ru: cur, last: cur };
      perEl[attr] = st;
    } else if (cur !== st.last) {
      st.ru = cur;
      st.last = cur;
    }
    var out = lang === 'en' ? translateCore(st.ru) : st.ru;
    if (out !== cur) {
      st.last = out;
      el.setAttribute(attr, out);
    }
  }

  function applyAttrs(el) {
    for (var i = 0; i < ATTRS.length; i++) applyAttr(el, ATTRS[i]);
  }

  function applySubtree(root) {
    if (!root) return;
    if (root.nodeType === 3) { applyText(root); return; }
    if (root.nodeType !== 1 && root.nodeType !== 9 && root.nodeType !== 11) return;
    var el = root.nodeType === 9 ? root.documentElement : root;
    if (!el) return;
    if (el.nodeType === 1) {
      if (SKIP_TAGS[el.tagName]) return;
      applyAttrs(el);
      if (el.querySelectorAll) {
        var marked = el.querySelectorAll('[title],[aria-label],[placeholder],[alt]');
        for (var a = 0; a < marked.length; a++) applyAttrs(marked[a]);
      }
    }
    var doc = el.ownerDocument || document;
    var walker = doc.createTreeWalker(el, NodeFilter.SHOW_TEXT, null);
    var n;
    while ((n = walker.nextNode())) {
      var p = n.parentNode;
      if (p && SKIP_TAGS[p.tagName]) continue;
      applyText(n);
    }
  }

  function disconnect() {
    if (observer) {
      observer.disconnect();
      observer = null;
    }
  }

  function connect() {
    if (observer || lang !== 'en' || typeof MutationObserver === 'undefined') return;
    observer = new MutationObserver(function (muts) {
      if (lang !== 'en') return;
      var added = [];
      var attrs = [];
      for (var i = 0; i < muts.length; i++) {
        var m = muts[i];
        if (m.type === 'childList') {
          for (var j = 0; j < m.addedNodes.length; j++) added.push(m.addedNodes[j]);
        } else if (m.type === 'characterData') {
          added.push(m.target);
        } else if (m.type === 'attributes') {
          attrs.push({ el: m.target, attr: m.attributeName });
        }
      }
      if (!added.length && !attrs.length) return;
      disconnect();
      try {
        for (var a = 0; a < attrs.length; a++) applyAttr(attrs[a].el, attrs[a].attr);
        for (var k = 0; k < added.length; k++) applySubtree(added[k]);
      } finally {
        connect();
      }
    });
    observer.observe(document.documentElement, {
      subtree: true,
      childList: true,
      characterData: true,
      attributes: true,
      attributeFilter: ATTRS
    });
  }

  function setLang(next) {
    var target = next === 'en' ? 'en' : 'ru';
    disconnect();
    lang = target;
    if (document.documentElement) {
      // applyUiLang() already sets <html lang>; only touch the attribute when
      // it really differs so browser translation heuristics never see a
      // redundant language change.
      if (document.documentElement.lang !== target) document.documentElement.lang = target;
      applySubtree(document.documentElement);
    }
    if (target === 'en') connect();
  }

  function t(s) {
    return lang === 'en' ? translateTextValue(String(s)) : String(s);
  }

  window.DSM_I18N = {
    setLang: setLang,
    getLang: function () { return lang; },
    t: t,
    translate: translateTextValue,
    apply: function (root) { applySubtree(root || document.documentElement); },
    dictionarySize: function () { return Object.keys(dict).length; },
    configured: Object.keys(dict).length > 0
  };
})();
