// The live picture on the front page: the program's own renderer (src/shader.wgsl), translated to
// WebGL 2, with a scene that DepthPaper prepared (packaging/export-demo.py wrote the pictures).
(function () {
  "use strict";
  var CANVAS = [2176, 1272], VISIBLE = [1920, 1080]; // prepared size and the part on the screen, in pixels
  var MM = [600, 337.5], REST = 600, FAR = 0.13, NEAR = -0.05; // as Look::relief in src/render.rs

  var VERTEX = "#version 300 es\nout vec2 uv;void main(){vec2 p=vec2((gl_VertexID<<1)&2,gl_VertexID&2);uv=p;gl_Position=vec4(p.x*2.-1.,1.-p.y*2.,0.,1.);}";
  var FRAGMENT = `#version 300 es
precision highp float; precision highp int; precision highp sampler2D;
in vec2 uv; out vec4 result;
uniform vec4 eye, screen, depth; // as in shader.wgsl
uniform vec2 size;
uniform sampler2D front, back, near; // near: r = front, g = back, b = halo

ivec2 texel(vec2 u) { return ivec2(clamp((u / screen.zw + .5) * size, vec2(0), size - 1.)); }
float sink(float n) { return mix(depth.x, depth.y, n); }
float frontSink(vec2 u) { return sink(texelFetch(near, texel(u), 0).r); }
float backSink(vec2 u) { return sink(texelFetch(near, texel(u), 0).g); }
vec3 frontColor(vec2 u) { return textureLod(front, u / screen.zw + .5, 0.).rgb; }
vec3 backColor(vec2 u) { return textureLod(back, u / screen.zw + .5, 0.).rgb; }

struct Hit { vec3 color; vec2 u; float hidden; };

Hit trace(vec2 p) {
  vec2 dir = (p - eye.xy) * (eye.w / eye.z) - p;
  float wNear = depth.y, wFar = depth.x;
  float travel = length(dir) * (wFar - wNear) * depth.z;
  int steps = int(clamp(ceil(travel / 1.25), 2., 128.));
  float dw = (wFar - wNear) / float(steps), jump = (wFar - wNear) * .03;
  float above = wNear - dw * .01, below = wFar;
  for (int i = 1; i <= steps; i++) {
    float w = wNear + dw * float(i);
    if (w >= frontSink(p + w * dir)) { below = w; break; }
    above = w;
  }
  for (int i = 0; i < 6; i++) {
    float w = .5 * (above + below);
    if (w >= frontSink(p + w * dir)) below = w; else above = w;
  }
  Hit hit;
  hit.u = p + below * dir;
  hit.hidden = 0.;
  if (below - frontSink(hit.u) < jump) {
    float k = texelFetch(near, texel(hit.u), 0).b * depth.w;
    hit.color = frontColor(hit.u);
    if (k > .003) hit.color = mix(hit.color, backColor(hit.u), min(k, 1.));
    return hit;
  }
  // The line of sight went behind an object: continue on the back layer.
  int left = max(int(ceil((wFar - above) / dw)), 1);
  float lo = above, hi = wFar;
  for (int i = 1; i <= left; i++) {
    float w = min(above + dw * float(i), wFar);
    if (w >= backSink(p + w * dir)) { hi = w; break; }
    lo = w;
  }
  for (int i = 0; i < 6; i++) {
    float w = .5 * (lo + hi);
    if (w >= backSink(p + w * dir)) hi = w; else lo = w;
  }
  hit.u = p + hi * dir;
  hit.color = backColor(hit.u);
  hit.hidden = 1.;
  return hit;
}

bool onEdge(vec2 u) {
  ivec2 t = texel(u), m = ivec2(size) - 1;
  float a = texelFetch(near, clamp(t + ivec2(1, 0), ivec2(0), m), 0).r, b = texelFetch(near, clamp(t - ivec2(1, 0), ivec2(0), m), 0).r;
  float c = texelFetch(near, clamp(t + ivec2(0, 1), ivec2(0), m), 0).r, d = texelFetch(near, clamp(t - ivec2(0, 1), ivec2(0), m), 0).r;
  return max(max(a, b), max(c, d)) - min(min(a, b), min(c, d)) > .03;
}

void main() {
  vec2 p = (uv - .5) * screen.xy;
  Hit first = trace(p);
  vec3 color = first.color;
  if (depth.w > 0. && (first.hidden > .5 || onEdge(first.u))) {
    float px = 1. / depth.z;
    color += trace(p + vec2(.375, .125) * px).color + trace(p + vec2(-.125, .375) * px).color
           + trace(p + vec2(-.375, -.125) * px).color + trace(p + vec2(.125, -.375) * px).color;
    color *= .2;
  }
  vec3 lo = color * 12.92, hi = 1.055 * pow(max(color, vec3(0)), vec3(1. / 2.4)) - .055;
  result = vec4(mix(hi, lo, vec3(lessThanEqual(color, vec3(.0031308)))), 1);
}`;

  var stage = document.getElementById("screen"), view = document.getElementById("view");
  var head = document.getElementById("head"), sight = document.getElementById("sight"), hint = document.getElementById("hint");
  var still = window.matchMedia("(prefers-reduced-motion: reduce)").matches;
  var touch = window.matchMedia("(hover: none)").matches;
  if (touch) hint.textContent = "Slide your finger over the picture.";

  var gl = view.getContext("webgl2", { alpha: false, antialias: false, powerPreference: "low-power" });
  if (!gl) return; // the flat picture stays

  function picture(name) {
    return new Promise(function (ok, no) {
      var i = new Image();
      i.onload = function () { ok(i); };
      i.onerror = no;
      i.src = "demo/" + name + ".webp";
    });
  }

  function shader(kind, text) {
    var s = gl.createShader(kind);
    gl.shaderSource(s, text);
    gl.compileShader(s);
    if (!gl.getShaderParameter(s, gl.COMPILE_STATUS)) throw new Error(gl.getShaderInfoLog(s));
    return s;
  }

  Promise.all(["front", "back", "depth"].map(picture)).then(function (pictures) {
    var program = gl.createProgram();
    gl.attachShader(program, shader(gl.VERTEX_SHADER, VERTEX));
    gl.attachShader(program, shader(gl.FRAGMENT_SHADER, FRAGMENT));
    gl.linkProgram(program);
    if (!gl.getProgramParameter(program, gl.LINK_STATUS)) throw new Error(gl.getProgramInfoLog(program));
    gl.useProgram(program);
    gl.bindVertexArray(gl.createVertexArray());
    gl.pixelStorei(gl.UNPACK_COLORSPACE_CONVERSION_WEBGL, gl.NONE);
    ["front", "back", "near"].forEach(function (name, n) {
      gl.activeTexture(gl.TEXTURE0 + n);
      gl.bindTexture(gl.TEXTURE_2D, gl.createTexture());
      var exact = name === "near";
      gl.texImage2D(gl.TEXTURE_2D, 0, exact ? gl.RGBA8 : gl.SRGB8_ALPHA8, gl.RGBA, gl.UNSIGNED_BYTE, pictures[n]);
      gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, exact ? gl.NEAREST : gl.LINEAR);
      gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MAG_FILTER, exact ? gl.NEAREST : gl.LINEAR);
      gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_S, gl.CLAMP_TO_EDGE);
      gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_T, gl.CLAMP_TO_EDGE);
      gl.uniform1i(gl.getUniformLocation(program, name), n);
    });
    var at = {};
    ["eye", "screen", "depth", "size"].forEach(function (n) { at[n] = gl.getUniformLocation(program, n); });
    gl.uniform2f(at.size, CANVAS[0], CANVAS[1]);
    gl.uniform4f(at.screen, MM[0], MM[1], MM[0] * CANVAS[0] / VISIBLE[0], MM[1] * CANVAS[1] / VISIBLE[1]);

    // The eye follows its goal like the program does: a spring without overshoot.
    var goal = [0, 0], pos = [0, 0], speed = [0, 0], shown = null;
    var touched = false, visible = true, running = false, last = 0, born = performance.now();

    function draw() {
      var w = Math.min(Math.round(stage.clientWidth * Math.min(window.devicePixelRatio || 1, 2)), VISIBLE[0]);
      var h = Math.round(w * 9 / 16);
      if (view.width !== w || view.height !== h) { view.width = w; view.height = h; shown = null; }
      if (shown && Math.abs(shown[0] - pos[0]) < 0.05 && Math.abs(shown[1] - pos[1]) < 0.05) return;
      shown = pos.slice();
      var px = w / MM[0], shift = Math.hypot(pos[0], pos[1]) * (FAR - NEAR) * px;
      gl.viewport(0, 0, w, h);
      gl.uniform4f(at.eye, pos[0], pos[1], REST, REST);
      gl.uniform4f(at.depth, FAR, NEAR, px, Math.min(Math.max((shift - 0.5) / 3, 0), 1));
      gl.drawArrays(gl.TRIANGLES, 0, 3);
      var x = 74 + pos[0] * 0.36, y = 47 - pos[1] * 0.04;
      head.setAttribute("cx", x.toFixed(1));
      head.setAttribute("cy", y.toFixed(1));
      sight.setAttribute("d", "M30 5L" + x.toFixed(1) + " " + y.toFixed(1) + "L118 5");
    }

    function frame(now) {
      if (!visible || document.hidden) { running = false; return; }
      var dt = Math.min((now - last) / 1000, 0.05);
      last = now;
      // Until somebody touches it, the picture sways a little to show that it is alive.
      if (!touched && !still) {
        var t = (now - born) / 1000;
        goal = [95 * Math.sin(t * 0.9), 22 * Math.sin(t * 1.3)];
      }
      var f = 2 * Math.PI * 1.6;
      for (var i = 0; i < 2; i++) {
        var pull = f * f * (goal[i] - pos[i]) - 2 * f * speed[i];
        speed[i] += pull * dt;
        pos[i] += speed[i] * dt;
      }
      draw();
      var calm = Math.abs(goal[0] - pos[0]) + Math.abs(goal[1] - pos[1]) < 0.05 && Math.abs(speed[0]) + Math.abs(speed[1]) < 0.05;
      if (calm && (touched || still)) { running = false; return; }
      requestAnimationFrame(frame);
    }

    function wake() {
      if (running || !visible || document.hidden) return;
      running = true;
      last = performance.now();
      requestAnimationFrame(frame);
    }

    function follow(e) {
      var r = stage.getBoundingClientRect();
      var part = function (v, a, n, reach) { return Math.min(Math.max((v - a - n / 2) / (n * reach), -1), 1); };
      goal = [130 * part(e.clientX, r.left, r.width, 0.6), 75 * part(e.clientY, r.top, r.height, 0.8)];
      touched = true;
      wake();
    }

    window.addEventListener("pointermove", follow, { passive: true });
    stage.addEventListener("pointerdown", follow, { passive: true });
    window.addEventListener("resize", function () { shown = null; draw(); });
    document.addEventListener("visibilitychange", wake);
    if ("IntersectionObserver" in window) {
      new IntersectionObserver(function (seen) { visible = seen[0].isIntersecting; wake(); }).observe(stage);
    }
    draw();
    view.classList.add("on");
    wake();
  }).catch(function (e) { console.error("The live picture does not work here:", e); });
})();
