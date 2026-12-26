/* NSGoGoGo Home 主页交互：无依赖，渐进增强。 */
(function () {
  "use strict";

  var doc = document;
  var root = doc.documentElement;
  root.classList.add("js");

  /* ---------- 移动端导航 ---------- */
  var header = doc.querySelector(".site-header");
  var navToggle = doc.querySelector(".nav-toggle");
  var nav = doc.getElementById("site-nav");
  var liveStatus = doc.getElementById("live-status");

  function setNav(open) {
    if (!header || !navToggle) return;
    header.classList.toggle("nav-open", open);
    navToggle.setAttribute("aria-expanded", open ? "true" : "false");
    var label = navToggle.querySelector(".nav-toggle-label");
    if (label) label.textContent = open ? "关闭" : "菜单";
  }

  if (navToggle && header && nav) {
    navToggle.addEventListener("click", function () {
      setNav(!header.classList.contains("nav-open"));
    });
    nav.addEventListener("click", function (event) {
      if (event.target.closest("a")) setNav(false);
    });
    doc.addEventListener("keydown", function (event) {
      if (event.key === "Escape" && header.classList.contains("nav-open")) {
        setNav(false);
        navToggle.focus();
      }
    });
    doc.addEventListener("click", function (event) {
      if (header.classList.contains("nav-open") && !event.target.closest(".site-header")) setNav(false);
    });
    var desktopQuery = window.matchMedia("(min-width: 961px)");
    if (desktopQuery.addEventListener) {
      desktopQuery.addEventListener("change", function (event) {
        if (event.matches) setNav(false);
      });
    }
  }

  /* ---------- 安装平台标签页 ---------- */
  var tabs = Array.prototype.slice.call(doc.querySelectorAll('[role="tab"]'));
  var panels = Array.prototype.slice.call(doc.querySelectorAll('[role="tabpanel"]'));

  function selectTab(tab, moveFocus) {
    tabs.forEach(function (item) {
      var active = item === tab;
      item.setAttribute("aria-selected", active ? "true" : "false");
      item.setAttribute("tabindex", active ? "0" : "-1");
      var panel = doc.getElementById(item.getAttribute("aria-controls"));
      if (panel) panel.hidden = !active;
    });
    if (moveFocus) tab.focus();
  }

  tabs.forEach(function (tab, index) {
    tab.addEventListener("click", function () {
      selectTab(tab, false);
    });
    tab.addEventListener("keydown", function (event) {
      var next = null;
      if (event.key === "ArrowRight") next = tabs[(index + 1) % tabs.length];
      else if (event.key === "ArrowLeft") next = tabs[(index - 1 + tabs.length) % tabs.length];
      else if (event.key === "Home") next = tabs[0];
      else if (event.key === "End") next = tabs[tabs.length - 1];
      if (next) {
        event.preventDefault();
        selectTab(next, true);
      }
    });
  });

  if (tabs.length && panels.length) {
    var initiallySelected = tabs.filter(function (t) { return t.getAttribute("aria-selected") === "true"; })[0] || tabs[0];
    selectTab(initiallySelected, false);
  }

  /* ---------- 复制命令 ---------- */
  function fallbackCopy(text) {
    var area = doc.createElement("textarea");
    area.value = text;
    area.setAttribute("readonly", "");
    area.style.position = "fixed";
    area.style.top = "-1000px";
    area.style.opacity = "0";
    doc.body.appendChild(area);
    area.select();
    var ok = false;
    try { ok = doc.execCommand("copy"); } catch (err) { ok = false; }
    doc.body.removeChild(area);
    return ok;
  }

  function copyText(text) {
    if (navigator.clipboard && window.isSecureContext) {
      return navigator.clipboard.writeText(text).then(function () { return true; }, function () { return fallbackCopy(text); });
    }
    return Promise.resolve(fallbackCopy(text));
  }

  function announce(message) {
    if (!liveStatus) return;
    liveStatus.textContent = "";
    window.setTimeout(function () { liveStatus.textContent = message; }, 30);
  }

  Array.prototype.forEach.call(doc.querySelectorAll("[data-copy]"), function (button) {
    var originalLabel = button.textContent;
    var timer = null;
    button.addEventListener("click", function () {
      var selector = button.getAttribute("data-copy");
      var target = selector ? doc.querySelector(selector) : null;
      if (!target) return;
      var text = (target.textContent || "").replace(/^\s+|\s+$/g, "");
      copyText(text).then(function (ok) {
        if (timer) window.clearTimeout(timer);
        button.classList.toggle("is-copied", ok);
        button.textContent = ok ? "已复制" : "请手动复制";
        announce(ok ? "命令已复制到剪贴板" : "复制失败，请手动选择命令");
        timer = window.setTimeout(function () {
          button.classList.remove("is-copied");
          button.textContent = originalLabel;
        }, 2000);
      });
    });
  });

  /* ---------- 滚动显现 ---------- */
  var revealItems = Array.prototype.slice.call(doc.querySelectorAll(".reveal"));
  if ("IntersectionObserver" in window && revealItems.length) {
    var observer = new IntersectionObserver(function (entries) {
      entries.forEach(function (entry) {
        if (entry.isIntersecting) {
          entry.target.classList.add("is-visible");
          observer.unobserve(entry.target);
        }
      });
    }, { rootMargin: "0px 0px -6% 0px", threshold: 0.06 });
    revealItems.forEach(function (item) { observer.observe(item); });
  } else {
    revealItems.forEach(function (item) { item.classList.add("is-visible"); });
  }

  /* ---------- 最新版本信息（失败时保留静态内容） ---------- */
  var REPO = "izyw/NSGoGoGo-Home";
  var controller = typeof AbortController !== "undefined" ? new AbortController() : null;
  var timeout = window.setTimeout(function () { if (controller) controller.abort(); }, 6000);

  fetch("https://api.github.com/repos/" + REPO + "/releases/latest", {
    headers: { "Accept": "application/vnd.github+json" },
    cache: "no-store",
    signal: controller ? controller.signal : undefined
  }).then(function (response) {
    if (!response.ok) throw new Error("release lookup failed");
    return response.json();
  }).then(function (release) {
    if (!release || !release.tag_name) return;
    var version = String(release.tag_name).replace(/^v/i, "");
    if (!/^\d+\.\d+\.\d+$/.test(version)) return;
    Array.prototype.forEach.call(doc.querySelectorAll("[data-latest-version]"), function (node) {
      node.textContent = "v" + version;
    });
    var assets = Array.isArray(release.assets) ? release.assets : [];
    var winAsset = assets.filter(function (asset) {
      return /windows-x86_64\.zip$/i.test(asset.name || "");
    })[0];
    if (winAsset && winAsset.browser_download_url) {
      Array.prototype.forEach.call(doc.querySelectorAll("[data-windows-download]"), function (link) {
        link.href = winAsset.browser_download_url;
      });
    }
  }).catch(function () {
    /* 静态兜底：v0.3.5 + Releases 页面链接 */
  }).then(function () {
    window.clearTimeout(timeout);
  });
})();
