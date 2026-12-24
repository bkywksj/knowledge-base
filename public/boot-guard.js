/*
 * 启动兜底：界面没加载出来时给出原因，而不是一直白屏。
 *
 * 为什么单独放一个文件、用 ES5 写：
 * main.tsx 里已有挂载失败的兜底页，但它在打包后的模块里。系统 WebView 太旧时
 * （用户反馈：荣耀 V30 Pro / 鸿蒙 2.0 打开空白），模块本身就解析或执行不了，
 * 那段兜底根本跑不到。这里是普通 <script>，比模块先执行，只用老浏览器也认的语法。
 * CSP 只允许 'self' 脚本，所以不能写成 index.html 里的内联脚本。
 *
 * main.tsx 挂载 React 前会设 window.__kbBooted = true，看到它就什么都不做。
 */
(function () {
  var firstError = "";
  var ERROR_WAIT_MS = 4000; // 有报错时多等一会儿：可能只是个无关紧要的报错，界面照样能出来
  var TIMEOUT_MS = 20000; // 没报错但一直没出界面（慢机器冷启动也不至于这么久）

  function record(msg) {
    if (!firstError && msg) firstError = String(msg).slice(0, 500);
  }

  window.addEventListener(
    "error",
    function (e) {
      // 资源加载失败（脚本 / 样式 404）没有 message，取出错的地址
      var target = e && e.target;
      if (target && target !== window && (target.src || target.href)) {
        record("资源加载失败：" + (target.src || target.href));
        return;
      }
      record((e && (e.message || (e.error && e.error.message))) || "未知错误");
    },
    true
  );
  window.addEventListener("unhandledrejection", function (e) {
    var r = e && e.reason;
    record(r && r.message ? r.message : String(r));
  });

  function booted() {
    if (window.__kbBooted) return true;
    var root = document.getElementById("root");
    return !!(root && root.firstChild);
  }

  function webviewVersion() {
    var m = /Chrome\/(\d+[\d.]*)/.exec(navigator.userAgent || "");
    return m ? "Chrome " + m[1] : "未知";
  }

  function escape(s) {
    return String(s).replace(/[<>&"]/g, function (c) {
      return { "<": "&lt;", ">": "&gt;", "&": "&amp;", '"': "&quot;" }[c];
    });
  }

  function show() {
    if (booted() || document.getElementById("kb-boot-guard")) return;
    var isAndroid = /Android/i.test(navigator.userAgent || "");
    var hint = isAndroid
      ? "多半是系统 WebView 版本太旧。请在应用市场搜索并更新「Android System WebView」" +
        "（华为 / 荣耀可能叫「华为浏览器内核」或「WebView」），更新后重新打开。"
      : "请尝试重新加载；仍然空白时把下面的信息发给我们。";
    var box = document.createElement("div");
    box.id = "kb-boot-guard";
    box.setAttribute(
      "style",
      "position:fixed;top:0;left:0;right:0;bottom:0;z-index:2147483647;overflow:auto;" +
        "background:#1e1e1e;color:#e6e6e6;padding:32px 20px;" +
        "font-family:system-ui,-apple-system,'Microsoft YaHei',sans-serif;"
    );
    box.innerHTML =
      '<div style="max-width:520px;margin:0 auto;">' +
      '<h1 style="font-size:20px;margin:0 0 12px;">界面没能加载出来</h1>' +
      '<p style="font-size:14px;line-height:1.6;color:#c8c8c8;margin:0 0 16px;">' +
      escape(hint) +
      "</p>" +
      '<pre style="background:#2a2a2a;border:1px solid #3a3a3a;border-radius:6px;padding:12px;' +
      'font-size:12px;line-height:1.5;color:#ff9c9c;white-space:pre-wrap;word-break:break-all;margin:0;">' +
      escape(
        "WebView：" +
          webviewVersion() +
          "\n错误：" +
          (firstError || "启动超时，未捕获到报错") +
          "\nUA：" +
          (navigator.userAgent || "")
      ) +
      "</pre>" +
      '<button type="button" id="kb-boot-guard-reload" style="margin-top:16px;padding:10px 20px;' +
      'font-size:15px;border:none;border-radius:6px;background:#7C63DC;color:#fff;">重新加载</button>' +
      "</div>";
    document.body.appendChild(box);
    var btn = document.getElementById("kb-boot-guard-reload");
    if (btn) {
      btn.onclick = function () {
        window.location.reload();
      };
    }
  }

  var started = Date.now();
  var timer = setInterval(function () {
    if (booted()) {
      clearInterval(timer);
      return;
    }
    var elapsed = Date.now() - started;
    if ((firstError && elapsed >= ERROR_WAIT_MS) || elapsed >= TIMEOUT_MS) {
      clearInterval(timer);
      show();
    }
  }, 500);
})();
