#!/usr/bin/env python3
"""Exercise the real Linux release on a private Weston compositor (issue #134)."""

import argparse
import base64
import fcntl
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import shlex
import signal
import socket
import subprocess
import sys
import time
import urllib.error
import urllib.request

from PIL import Image, ImageChops, ImageStat

sys.dont_write_bytecode = True


ROOT = Path(__file__).resolve().parents[3]
FIXTURE = "sony-a7c2-15mp-uncompressed.ARW"
WIDTH, HEIGHT = 1680, 1050


def sha(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def save(path, value):
    path.write_text(json.dumps(value, indent=2) + "\n")


def wait_for(check, description, timeout=45):
    deadline = time.monotonic() + timeout
    while True:
        value = check()
        if value:
            return value
        if time.monotonic() >= deadline:
            raise RuntimeError("Timed out: " + description)
        time.sleep(0.25)


def request(url, body=None, method=None):
    payload = json.dumps(body).encode() if body is not None else None
    req = urllib.request.Request(url, data=payload, method=method,
                                 headers={"Content-Type": "application/json"})
    try:
        with urllib.request.urlopen(req, timeout=30) as response:
            result = json.load(response)
    except urllib.error.HTTPError as error:
        raise RuntimeError(error.read().decode()) from error
    if isinstance(result.get("value"), dict) and "error" in result["value"]:
        raise RuntimeError(str(result["value"]))
    return result


class Smoke:
    def __init__(self, case):
        self.case = case
        self.processes = []
        self.result = {"passed": False, "steps": []}
        self.url = None

    def start(self, command, name, env=None):
        with (self.case / (name + ".log")).open("w") as log:
            process = subprocess.Popen(command, env=env, stdout=log,
                                       stderr=subprocess.STDOUT, start_new_session=True)
        self.processes.append(process)
        return process

    def execute(self, script, args=None):
        return request(self.url + "/execute/sync", {"script": script, "args": args or []})["value"]

    def step(self, name, evidence=None):
        self.result["steps"].append({"name": name, "evidence": evidence})
        save(self.case / "result.json", self.result)
        print("PASS " + name, flush=True)

    def capture(self, name):
        folder = self.case / "captures" / name
        folder.mkdir(parents=True)
        (self.case / "config/user-dirs.dirs").write_text(
            "XDG_PICTURES_DIR=" + json.dumps(str(folder)) + "\n")
        env = os.environ.copy()
        env["XDG_PICTURES_DIR"] = str(folder)
        # Constrain even a screenshooter fallback path to this owned case.
        with (folder / "capture.log").open("w") as log:
            subprocess.run(["bwrap", "--ro-bind", "/", "/", "--bind",
                            str(self.case), str(self.case), "--", "weston-screenshooter"],
                           env=env, cwd=folder, stdout=log, stderr=subprocess.STDOUT,
                           timeout=20, check=True)
        files = list(folder.glob("*.png"))
        if len(files) != 1:
            raise RuntimeError("Expected one compositor screenshot: " + name)
        with Image.open(files[0]) as image:
            if image.size != (WIDTH, HEIGHT):
                raise RuntimeError("Unexpected compositor dimensions")
        return files[0]

    def snapshot(self, name):
        data = self.execute("""return {
          text: document.body.innerText,
          buttons: [...document.querySelectorAll('button')].map(e => ({
            text: e.innerText, tooltip: e.getAttribute('data-tooltip'), disabled: e.disabled})),
          images: [...document.images].map(e => ({src:e.src, complete:e.complete,
            width:e.naturalWidth, height:e.naturalHeight})),
          errors: window.__RAPIDROOM_SMOKE_ERRORS__
        };""")
        save(self.case / (name + "-dom.json"), data)
        return data

    def key(self, code, key, ctrl=False):
        self.execute("""document.activeElement?.blur();
          for (const type of ['keydown','keyup']) document.dispatchEvent(new KeyboardEvent(type,
            {bubbles:true,code:arguments[0],key:arguments[1],ctrlKey:arguments[2]}));
          return true;""", [code, key, ctrl])

    def editor_shows(self, name):
        """The editor is open on `name`: its toolbar (around Back to Library) names the photo."""
        return self.execute("""const back=document.querySelector('[data-bench-id="back-to-library"]');
          const bar=back?.parentElement?.parentElement;
          return !!bar && bar.innerText.includes(arguments[0]) &&
            !!document.querySelector('button[data-bench-id="undo"]') &&
            document.body.innerText.includes('Exposure');""", [name])

    def slider(self, label):
        return self.execute("""const e=[...document.querySelectorAll('input[type=range]')]
          .find(e=>e.parentElement.parentElement.textContent.trim().startsWith(arguments[0]));
          if (!e) throw Error('Missing slider '+arguments[0]);
          const r=e.getBoundingClientRect();
          return {value:Number(e.value),min:Number(e.min),max:Number(e.max),step:Number(e.step),
            width:r.width,height:r.height};""", [label])

    def drag(self, label, value):
        before = self.slider(label)
        self.execute("""const e=[...document.querySelectorAll('input[type=range]')]
          .find(e=>e.parentElement.parentElement.textContent.trim().startsWith(arguments[0]));
          const r=e.getBoundingClientRect(),x=r.left+(arguments[1]-Number(e.min)) /
            (Number(e.max)-Number(e.min))*r.width;
          e.dispatchEvent(new MouseEvent('mousedown',{bubbles:true,cancelable:true,button:0,buttons:1,
            clientX:x,clientY:r.top+r.height/2}));return true;""", [label, value])
        time.sleep(0.3)  # React installs the document drag listeners after mousedown.
        self.execute("""document.dispatchEvent(new MouseEvent('mouseup',{bubbles:true,button:0}));return true;""")
        after = wait_for(lambda: self.slider(label) if self.slider(label)["value"] != before["value"] else None,
                         label + " changes")
        # MouseEvent coordinates are integral in WebKit; allow track pixel quantization.
        tolerance = 2 * after["step"] + 3 * (after["max"] - after["min"]) / after["width"]
        if abs(after["value"] - value) > tolerance:
            raise RuntimeError(f"Slider missed requested position: {label}, requested={value}, observed={after}, before={before}")
        return {"label": label, "requested": value, "before": before, "after": after}

    def crop(self, path):
        native=path.with_suffix('.preview.png')
        if native.exists():
            with Image.open(native) as image:return image.convert('RGB')
        with Image.open(path) as image:
            return image.convert("RGB").crop(self.roi)

    def stable_preview(self, name):
        previous = None
        for attempt in range(12):
            time.sleep(0.5)
            path = self.capture(name + "-" + str(attempt))
            if (self.case / "presets-test.json").exists() or (self.case / "style-stack-test.json").exists():
                frame=request(self.url+'/execute/async',{'script':"""const done=arguments[arguments.length-1];
                  const images=[...document.querySelectorAll('svg image')].filter(e=>{const r=e.getBoundingClientRect();return r.width>500&&r.height>300&&Number(getComputedStyle(e).opacity)>.99});
                  const image=images.at(-1);if(!image){done({error:'Native preview missing'});return;}
                  const decoded=new Image();decoded.onload=()=>{try{const canvas=document.createElement('canvas');canvas.width=decoded.naturalWidth;canvas.height=decoded.naturalHeight;canvas.getContext('2d').drawImage(decoded,0,0);done({png:canvas.toDataURL('image/png').split(',')[1]})}catch(e){done({error:String(e)})}};decoded.onerror=()=>done({error:'Preview decode failed'});decoded.src=image.getAttribute('href');""",'args':[]})['value']
                if 'error' in frame:raise RuntimeError(frame)
                path.with_suffix('.preview.png').write_bytes(base64.b64decode(frame['png']))
            image = self.crop(path)
            if previous is not None and ImageChops.difference(previous, image).getbbox() is None:
                stats = ImageStat.Stat(image)
                if max(stats.stddev) < 10 or max(stats.mean) < 10:
                    previous = image
                    continue
                return path
            previous = image
        raise RuntimeError("Preview did not settle: " + name)

    def terminal_type(self, text):
        # Exercise xterm's ordinary keyboard listeners, then the real Tauri PTY.
        self.execute("""const e=document.querySelector('[data-terminal-panel] textarea');
          if(!e)throw Error('Terminal input missing');e.focus();
          for(const c of arguments[0]) {
            if(c==='\\r') {
              e.dispatchEvent(new KeyboardEvent('keydown',{bubbles:true,cancelable:true,
                key:'Enter',code:'Enter',keyCode:13,which:13}));
              e.dispatchEvent(new KeyboardEvent('keyup',{bubbles:true,key:'Enter',code:'Enter',keyCode:13}));
            } else {
              e.dispatchEvent(new KeyboardEvent('keydown',{bubbles:true,cancelable:true,key:c,keyCode:0}));
              e.dispatchEvent(new KeyboardEvent('keypress',{bubbles:true,cancelable:true,
                key:c,charCode:c.charCodeAt(0),keyCode:c.charCodeAt(0),which:c.charCodeAt(0)}));
              e.dispatchEvent(new KeyboardEvent('keyup',{bubbles:true,key:c,keyCode:0}));
            }
          }return true;""", [text])

    def terminal_text(self):
        return self.execute("return document.querySelector('[data-terminal-panel] .xterm-rows')?.textContent || ''; ")

    def terminal_drag(self, region):
        points = self.execute("""const a=document.querySelector('[data-tab-id=layout-tab-terminal]'),
          b=document.querySelector('[data-layout-region="'+arguments[0]+'"]');
          if(!a||!b)throw Error('Dock target missing');const r=a.getBoundingClientRect(),s=b.getBoundingClientRect();
          // The empty split overlay depends on the existing switcher's placement.
          const switcher=b.querySelector('[data-layout-tab]')?.parentElement;
          const tabsAtBottom=switcher?.classList.contains('border-t');
          const y=arguments[0].endsWith('Top') ? s.top+s.height*(tabsAtBottom?0.75:0.25) : s.top+s.height/2;
          return [r.left+r.width/2,r.top+r.height/2,s.left+s.width/2,y];""", [region])
        self.execute("""const e=document.querySelector('[data-tab-id=layout-tab-terminal]');
          e.dispatchEvent(new PointerEvent('pointerdown',{bubbles:true,cancelable:true,
            pointerId:1,pointerType:'mouse',isPrimary:true,button:0,buttons:1,
            clientX:arguments[0],clientY:arguments[1]}));return true;""", points[:2])
        time.sleep(0.2)
        for x, y in [(points[0]+10, points[1]+10), (points[2], points[3])]:
            self.execute("""document.dispatchEvent(new PointerEvent('pointermove',
              {bubbles:true,pointerId:1,pointerType:'mouse',isPrimary:true,buttons:1,
               clientX:arguments[0],clientY:arguments[1]}));return true;""", [x, y])
            time.sleep(0.3)
        self.execute("""document.dispatchEvent(new PointerEvent('pointerup',
          {bubbles:true,pointerId:1,pointerType:'mouse',isPrimary:true,button:0,
           clientX:arguments[0],clientY:arguments[1]}));return true;""", points[2:])
        wait_for(lambda: self.execute("return document.querySelector('[data-terminal-panel]')"
          "?.closest('[data-layout-region]')?.dataset.layoutRegion === arguments[0];", [region]),
                 "terminal docks in " + region)

    def terminal_flow(self):
        policy = self.execute("return [...document.querySelectorAll('meta[http-equiv]')]"
          ".filter(e=>e.httpEquiv.toLowerCase()==='content-security-policy').map(e=>e.content);")
        # Tauri's custom protocol supplies CSP as a response header on WebKitGTK.
        headers = request(self.url + "/execute/async", {"script": """
          const done=arguments[arguments.length-1];
          fetch(location.href).then(r=>done({policy:r.headers.get('content-security-policy')}))
            .catch(e=>done({error:String(e)}));""", "args": []})["value"]
        if headers.get("policy"):
            policy.append(headers["policy"])
        if not policy or any("unsafe-eval" in value or "clerk" in value.lower() for value in policy):
            raise RuntimeError("Native strict CSP missing or broadened: " + str(headers))
        control = request(self.url + "/execute/async", {"script": """
          const callback=arguments[arguments.length-1], script=document.createElement('script');
          let violation=null,finished=false;
          const listener=e=>{if(e.blockedURI==='data' && e.effectiveDirective.startsWith('script-src'))
            violation={directive:e.effectiveDirective,policy:e.originalPolicy};};
          document.addEventListener('securitypolicyviolation',listener);
          const done=()=>{if(finished)return;finished=true;script.remove();
            document.removeEventListener('securitypolicyviolation',listener);
            callback({executed:window.__RR_CSP_CONTROL__===true,violation});};
          script.src='data:text/javascript,window.__RR_CSP_CONTROL__=true';
          script.onload=done;script.onerror=()=>setTimeout(done,100);
          document.body.append(script);setTimeout(done,2000);""", "args": []})["value"]
        if control.get("executed") or not control.get("violation"):
            raise RuntimeError("Native CSP negative control failed: " + str(control))
        self.step("native strict CSP", {"policy": policy, "nonlocal_script_control": control})
        self.execute("""document.querySelector('[data-tab-id=layout-tab-terminal]').click();return true;""")
        wait_for(lambda: self.execute("return !!document.querySelector('[data-terminal-open]');"), "terminal panel")
        self.execute("""document.querySelector('[data-terminal-open]').click();return true;""")
        wait_for(lambda: self.execute("return !!document.querySelector('[data-terminal-panel] textarea');"), "xterm input")
        env_file = self.case / "tools/pty-env.txt"
        self.terminal_type("printf '%s_%s\\n' RR_NATIVE PTY; printf '%s|%s' \"$PWD\" \"$RAPIDROOM_FOLDER\" > " + shlex.quote(str(env_file)) + "\r")
        wait_for(lambda: env_file.exists(), "real PTY command executes")
        expected = str(self.case / "input")
        if env_file.read_text() != expected + "|" + expected:
            raise RuntimeError("PTY folder/environment mismatch")
        wait_for(lambda: "RR_NATIVE_PTY" in self.terminal_text(), "real PTY output")
        count = self.terminal_text().count("RR_NATIVE_PTY")
        self.capture("terminal-bottom")
        self.terminal_drag("leftTop")
        if self.terminal_text().count("RR_NATIVE_PTY") != count:
            raise RuntimeError("Docking replayed or lost terminal output")
        self.capture("terminal-left")
        self.terminal_drag("bottom")
        height = self.execute("""const h=document.querySelector('[data-bottom-dock]').getBoundingClientRect().height,
          e=document.querySelector('[aria-label="Resize bottom panel"]');
          e.dispatchEvent(new KeyboardEvent('keydown',{bubbles:true,key:'ArrowUp'}));return h;""")
        wait_for(lambda: self.execute("return document.querySelector('[data-bottom-dock]').getBoundingClientRect().height;") >= height + 19,
                 "bottom dock resizes")
        self.execute("""document.querySelector('[aria-label="Collapse bottom panel"]').click();return true;""")
        wait_for(lambda: self.execute("return !document.querySelector('[data-terminal-panel]');"), "dock collapsed")
        self.execute("""document.querySelector('[data-tab-id=layout-tab-terminal]').click();return true;""")
        wait_for(lambda: self.execute("return !!document.querySelector('[data-terminal-panel] textarea');"), "same tab reopened")
        if self.terminal_text().count("RR_NATIVE_PTY") != count:
            raise RuntimeError("Panel reopen replayed or lost output")
        self.step("PTY input/output, docking, resize and collapse", {"folder": expected, "marker_occurrences": count})
        if json.loads((self.case / "terminal-test.json").read_text())["real_assistants"]:
            from terminal_clients import run_launch_checks
            run_launch_checks(self.case, self)
        else:
            records = self.case / "tools/agents.txt"
            for agent in ("claude", "codex"):
                self.execute("""document.querySelector('[data-start-agent="'+arguments[0]+'"]').click();return true;""", [agent])
                wait_for(lambda: records.exists() and agent in records.read_text(), "built-in stub " + agent)
            self.execute("""document.querySelector('[aria-label="Collapse bottom panel"]').click();return true;""")
            self.execute("""const e=document.querySelector('[data-agent-launcher] select');
              e.value='external';e.dispatchEvent(new Event('change',{bubbles:true}));return true;""")
            for agent in ("claude", "codex"):
                before = records.read_text().count(agent + "|")
                self.execute("""document.querySelector('[data-start-agent="'+arguments[0]+'"]').click();return true;""", [agent])
                wait_for(lambda: records.read_text().count(agent + "|") > before, "external stub " + agent)
                if self.execute("return !!document.querySelector('[data-terminal-panel]');"):
                    raise RuntimeError("External start opened the built-in panel")
            lines = records.read_text().splitlines()
            if len(lines) != 4 or any(line.split('|')[1:3] != [expected, expected] for line in lines):
                raise RuntimeError("Built-in/external stub launch environment differs")
            self.step("built-in and external shell-typed assistant launch", {"records": lines, "real_assistants_started": False, "mcp_parity": "pending #116 integration"})
        # Leave a real background job in a PTY, then verify app quit removes it.
        self.execute("""document.querySelector('[data-tab-id=layout-tab-terminal]').click();return true;""")
        wait_for(lambda: self.execute("""return !!document.querySelector('[aria-label="New terminal tab"]');"""), "terminal header")
        self.execute("""document.querySelector('[aria-label="New terminal tab"]').click();return true;""")
        wait_for(lambda: self.execute("return !!document.querySelector('[data-terminal-panel] textarea');"), "fresh shell")
        pid_file = self.case / "tools/background-pid.txt"
        self.terminal_type("sleep 120 & printf '%s' \"$!\" > " + shlex.quote(str(pid_file)) + "\r")
        wait_for(lambda: pid_file.exists() and pid_file.read_text().strip(), "owned background process")
        self.background_pid = int(pid_file.read_text())
        self.capture("terminal-final")

    def run(self):
        runtime = Path(os.environ["XDG_RUNTIME_DIR"])
        if os.environ.get("DISPLAY") or os.environ["WAYLAND_DISPLAY"] != "rapidroom-smoke":
            raise RuntimeError("Private display isolation missing")
        self.start(["weston", "--backend=headless", "--renderer=gl", "--shell=kiosk-shell.so",
                    "--socket=rapidroom-smoke", f"--width={WIDTH}", f"--height={HEIGHT}",
                    "--no-config", "--idle-time=0", "--debug", "--fake-seat"], "weston")
        wait_for(lambda: (runtime / "rapidroom-smoke").is_socket(), "private compositor", 20)
        with socket.socket() as sock:
            sock.bind(("127.0.0.1", 0))
            port = sock.getsockname()[1]
        env = os.environ.copy()
        env["RAPIDROOM_NATIVE_UI_TEST_PORT"] = str(port)
        if (self.case / "native-wheel.so").exists():
            env["LD_PRELOAD"] = str(self.case / "native-wheel.so")
            env["RAPIDROOM_TEST_NATIVE_WHEEL_FILE"] = str(self.case / "native-wheel.command")
        app = self.start([str(self.case / "engine/rapidroom")], "app", env)
        base = f"http://127.0.0.1:{port}"

        def driver_ready():
            if app.poll() is not None:
                raise RuntimeError("App exited during startup")
            try:
                return request(base + "/status")
            except (OSError, RuntimeError):
                return None

        wait_for(driver_ready, "embedded driver", 60)
        session = request(base + "/session", {"capabilities": {"alwaysMatch": {}}})["value"]["sessionId"]
        self.url = base + "/session/" + session
        startup = {"phase": "read-only frontend readiness", "script_timeouts_retried": 0}
        save(self.case / "driver-startup.json", startup)

        def frontend_ready():
            try:
                return self.execute("return !!document.querySelector('#root')?.children.length && "
                                    "Array.isArray(window.__RAPIDROOM_SMOKE_ERRORS__);")
            except RuntimeError as error:
                # The driver can advertise readiness before its first script
                # callback is attached. Only this side-effect-free probe retries.
                if startup["script_timeouts_retried"] or not re.search(
                    r"['\"]error['\"]\s*:\s*['\"]script timeout['\"]", str(error)
                ):
                    raise
                startup.update(script_timeouts_retried=1, first_probe_error=str(error))
                save(self.case / "driver-startup.json", startup)
                return False

        wait_for(frontend_ready, "real frontend", 90)
        wait_for(lambda: self.execute("return [...document.querySelectorAll('button')].some("
                                      "e=>e.innerText.trim()==='Continue Session' && !e.disabled);"),
                 "Continue Session control", 90)
        startup["phase"] = "frontend ready before Continue Session"
        save(self.case / "driver-startup.json", startup)
        self.execute("""const e=[...document.querySelectorAll('button')]
          .find(e=>e.innerText.trim()==='Continue Session');
          if(!e)throw Error('Continue Session missing');e.click();return true;""")
        wait_for(lambda: self.execute("return [...document.images].some(e=>e.src.startsWith('asset:') && "
                                      "e.complete && e.naturalWidth>100);"), "real library thumbnail")
        self.capture("library")
        self.step("library thumbnail", self.snapshot("library")["images"])
        if (self.case / "compare-read-only-test.json").exists():
            from compare_read_only import run_compare_read_only
            run_compare_read_only(self.case, self, wait_for)
        if (self.case / "stacks-test.json").exists():
            from stacks import run_stack_checks
            run_stack_checks(self, wait_for)
        if (self.case / "file-transfers-test.json").exists():
            from file_transfers import run_transfer_checks
            run_transfer_checks(self, wait_for)
        if (self.case / "filter-chips-test.json").exists():
            from filter_chips import run_filter_chip_checks
            run_filter_chip_checks(self, wait_for)
        if (self.case / "dock-layout-test.json").exists():
            from dock_layout import run_layout_checks
            run_layout_checks(self.case, self)
        self.execute("""const e=[...document.images].find(e=>e.src.startsWith('asset:') && e.alt==='smoke.ARW');
          if(!e)throw Error('Smoke thumbnail missing');
          e.dispatchEvent(new MouseEvent('dblclick',{bubbles:true,button:0}));return true;""")
        # Dimensions are no longer shown in the editor; the exported JPEG's are checked below.
        wait_for(lambda: self.editor_shows("smoke.ARW"), "editor opens")
        rect = self.execute("""const e=[...document.querySelectorAll('svg')]
          .filter(e=>e.getBoundingClientRect().width>500 && e.getBoundingClientRect().height>300)[0];
          if(!e)throw Error('Preview bounds missing');const r=e.getBoundingClientRect();
          return [r.left,r.top,r.right,r.bottom];""")
        if not (0 <= rect[0] < rect[2] <= WIDTH and 0 <= rect[1] < rect[3] <= HEIGHT):
            raise RuntimeError("Preview extends beyond compositor output")
        self.roi = tuple(round(v) for v in rect)
        wait_for(lambda: "[process_preview_job] full" in (self.case / "app.log").read_text(),
                 "GPU-processed editor preview")
        baseline = self.stable_preview("preview")
        if (self.case / "lightroom-test.json").exists():
            from lightroom import run_lightroom_checks
            run_lightroom_checks(self, wait_for, baseline)
        self.step("native preview", {"roi": self.roi, "capture": str(baseline.relative_to(self.case))})
        if (self.case / "print-proof-test.json").exists():
            from print_proof import run_proof_checks
            run_proof_checks(self, wait_for, baseline)
        if (self.case / "zoom-test.json").exists():
            from zoom import run_zoom_checks
            run_zoom_checks(self, wait_for)
            # HiFi zoom keeps the full-resolution preview on zoom-out. The
            # next adjustment renders at fit resolution, so normalize through
            # an ordinary public Exposure edit/reset before the Undo comparison.
            self.drag("Exposure", 0.5)
            self.execute("""const e=[...document.querySelectorAll('input[type=range]')]
              .find(e=>e.parentElement.parentElement.textContent.trim().startsWith('Exposure'));
              e.dispatchEvent(new MouseEvent('dblclick',{bubbles:true,cancelable:true}));return true;""")
            wait_for(lambda: self.slider("Exposure")["value"] == 0, "neutral fit-resolution preview")
            baseline = self.stable_preview("post-zoom-fit")
            self.step("post-zoom fit preview", {"capture": str(baseline.relative_to(self.case))})
        if (self.case / "af-points-test.json").exists():
            from af_points import run_af_points_checks
            run_af_points_checks(self, wait_for, baseline)
        if (self.case / "style-stack-test.json").exists():
            from style_stack import run_style_stack_checks
            run_style_stack_checks(self, wait_for, baseline)
        if (self.case / "presets-test.json").exists():
            from presets import run_preset_checks
            run_preset_checks(self, wait_for, baseline)
        if (self.case / "point-color-test.json").exists():
            from point_color import run_point_color_checks
            run_point_color_checks(self, wait_for, baseline)
        if (self.case / "lightroom-ai-masks-test.json").exists():
            from lightroom_ai_masks import run_ai_mask_checks
            run_ai_mask_checks(self, wait_for)
        if (self.case / "crs-interop-test.json").exists():
            from crs_interop import run_crs_checks
            run_crs_checks(self, wait_for)
        if (self.case / "xmp-photo-policy-test.json").exists():
            from xmp_photo_policy import run_photo_policy_checks
            run_photo_policy_checks(self, wait_for)
        if (self.case / "lightroom-import-test.json").exists():
            from lightroom_import import run_lightroom_import_checks
            run_lightroom_import_checks(self, wait_for, baseline)
            final = self.snapshot("final")
            if final["errors"]:
                raise RuntimeError("Frontend errors: " + str(final["errors"]))
            request(self.url + "/window", method="DELETE")
            app.wait(timeout=10)
            if app.returncode != 0:
                raise RuntimeError("App did not quit cleanly")
            native_errors = [line for line in (self.case / "app.log").read_text().splitlines()
                             if re.search(r"\[ERROR\]|CRITICAL|panicked at|Segmentation fault", line)]
            if native_errors:
                raise RuntimeError("Native errors: " + str(native_errors))
            self.step("clean exit and no frontend/native errors", {"exit_code": app.returncode})
            self.result["passed"] = True
            return
        if (self.case / "untrusted-text-test.json").exists():
            from untrusted_text import run_untrusted_checks
            run_untrusted_checks(self.case, self, wait_for, baseline)
        if (self.case / "palette-test.json").exists():
            from palette import run_palette_checks
            run_palette_checks(self, wait_for, baseline)
        if (self.case / "jpeg-metadata-test.json").exists():
            from jpeg_metadata import run_jpeg_checks
            run_jpeg_checks(self, wait_for)
            baseline = self.stable_preview("post-jpeg-metadata")
        if (self.case / "culling-precision-test.json").exists():
            from culling_precision import run_culling_precision
            run_culling_precision(self)
            baseline = self.stable_preview("post-culling-precision")
        if (self.case / "compare-modes-test.json").exists():
            from compare_modes import run_compare_modes
            run_compare_modes(self, wait_for)
            baseline = self.stable_preview("post-compare-modes")
        if (self.case / "saved-history-test.json").exists():
            from saved_history import run_saved_history
            run_saved_history(self, wait_for)
            baseline = self.stable_preview("post-saved-history")
        edits = [self.drag("Exposure", 1), self.drag("Contrast", 20)]
        edited = self.stable_preview("edited")
        difference = ImageStat.Stat(ImageChops.difference(self.crop(baseline), self.crop(edited)))
        if max(difference.mean) < 5:
            raise RuntimeError("Slider edits did not change the native preview")
        self.step("edits change preview", {"edits": edits, "mean_absolute_difference": difference.mean})
        undo_count = 0
        while self.slider("Exposure")["value"] or self.slider("Contrast")["value"]:
            if undo_count >= 4:
                raise RuntimeError("Undo did not restore the edited sliders")
            before_undo = [self.slider(label)["value"] for label in ("Exposure", "Contrast")]
            self.execute("""const e=document.querySelector('button[data-bench-id="undo"]');
              if(!e||e.disabled)throw Error('Undo unavailable');e.click();return true;""")
            wait_for(lambda: [self.slider(label)["value"] for label in ("Exposure", "Contrast")] != before_undo,
                     "Undo changes edited sliders")
            undo_count += 1
            time.sleep(0.3)
        restored = self.stable_preview("restored")
        if ImageChops.difference(self.crop(baseline), self.crop(restored)).getbbox() is not None:
            raise RuntimeError("Undo did not restore exact native preview pixels")
        self.step("Undo restores preview exactly", {"undo_clicks": undo_count})
        if (self.case / "crop-noop-test.json").exists():
            from crop_noop import run_crop_checks
            run_crop_checks(self.case, self, restored)
        self.key("Comma", ",", True)
        wait_for(lambda: self.execute("return !!document.querySelector('#compact-adjustments-toggle');"), "settings")
        self.execute("""const e=document.querySelector('#compact-adjustments-toggle');
          e.closest('label').scrollIntoView({block:'center'});if(!e.checked)e.click();return true;""")
        self.capture("settings-compact")
        self.key("Escape", "Escape")
        wait_for(lambda: self.execute("return !document.querySelector('#compact-adjustments-toggle');"),
                 "settings overlay closes")
        wait_for(lambda: self.execute("return !!document.querySelector('input[type=range][aria-label=Exposure]');"),
                 "Compact adjustment layout")
        settings = self.case / "data/io.github.CyberTimon.RapidRAW/settings.json"
        wait_for(lambda: json.loads(settings.read_text()).get("adjustmentDensity") == "compact", "Compact persisted")
        self.stable_preview("compact")
        self.step("Compact enabled and persisted", self.slider("Exposure"))
        if (self.case / "atomic-exports-test.json").exists():
            from atomic_exports import observe_atomic_exports
            observe_atomic_exports(self)
        self.key("KeyE", "e")
        wait_for(lambda: self.execute("return [...document.querySelectorAll('button[aria-haspopup=listbox]')]"
                                      ".some(e=>e.innerText.trim()==='Custom folder');"), "Export panel")
        if (self.case / "print-proof-test.json").exists():
            from print_proof import prepare_export
            prepare_export(self, wait_for)
        self.execute("""[...document.querySelectorAll('button[aria-haspopup=listbox]')]
          .find(e=>e.innerText.trim()==='Custom folder').click();return true;""")
        wait_for(lambda: self.execute("return !!document.querySelector('[role=listbox]');"), "destination choices")
        self.execute("""const e=[...document.querySelectorAll('[role=listbox] button')]
          .find(e=>e.innerText.trim()==='Original image folder');
          if(!e)throw Error('Original folder choice missing');e.click();return true;""")
        self.capture("export-ready")
        existing_jpegs = set((self.case / "input").rglob("*.jpg"))
        self.execute("""const e=[...document.querySelectorAll('button')].find(e=>e.innerText.trim()==='Export Image');
          if(!e||e.disabled)throw Error('Export Image unavailable');e.click();return true;""")
        files = wait_for(lambda: list(set((self.case / "input").rglob("*.jpg")) - existing_jpegs), "JPEG export", 90)
        wait_for(lambda: self.execute("return document.body.innerText.includes('Export successful!');"),
                 "native export completion")
        if len(files) != 1:
            raise RuntimeError("Expected one exported JPEG")
        with Image.open(files[0]) as image:
            image.load()
            if image.format != "JPEG" or image.size != (4608, 3072):
                raise RuntimeError("Incorrect JPEG format or dimensions")
        if (self.case / "print-proof-test.json").exists():
            from print_proof import check_export
            check_export(self, files[0])
        self.capture("export-done")
        self.step("GUI JPEG export", {"file": str(files[0].relative_to(self.case)), "sha256": sha(files[0])})
        if (self.case / "atomic-exports-test.json").exists():
            from atomic_exports import run_atomic_export_checks
            run_atomic_export_checks(self, wait_for, files[0])
        if (self.case / "mcp-packaging-test.json").exists():
            from mcp_packaging import run_packaging_checks
            run_packaging_checks(self.case, self)
        elif (self.case / "terminal-test.json").exists():
            self.terminal_flow()
        if (self.case / "mcp-masks-test.json").exists():
            from mcp_masks import run_mask_checks
            run_mask_checks(self.case, self)
        elif (self.case / "mcp-compact-test.json").exists():
            from mcp_compact import run_compact_checks
            run_compact_checks(self.case, self)
        elif (self.case / "mcp-revisions-test.json").exists():
            from mcp_revisions import run_revision_checks
            run_revision_checks(self.case, self)
        elif (self.case / "mcp-measure-test.json").exists():
            from mcp_measure import run_measure_checks
            run_measure_checks(self.case, self)
        elif (self.case / "mcp-skill-test.json").exists():
            from mcp_skill import run_skill_checks
            run_skill_checks(self.case, self)
        elif (self.case / "mcp-history-test.json").exists():
            from mcp_history import run_history_checks
            run_history_checks(self.case, self)
        elif (self.case / "mcp-clients-test.json").exists() and not (self.case / "terminal-test.json").exists():
            from mcp_clients import run_client_checks
            self.step("real Claude Code and Codex edit the open photo", run_client_checks(self.case, self))
        if (self.case / "mask-probe-test.json").exists():
            from mask_probe import run_mask_probe_checks
            run_mask_probe_checks(self.case, self)
        if (self.case / "mask-drop-test.json").exists():
            from mask_drop import run_mask_drop_checks
            run_mask_drop_checks(self, wait_for)
        final = self.snapshot("final")
        if final["errors"]:
            raise RuntimeError("Frontend errors: " + str(final["errors"]))
        request(self.url + "/window", method="DELETE")
        app.wait(timeout=10)
        if app.returncode != 0:
            raise RuntimeError("App did not quit cleanly")
        if (self.case / "mcp-packaging-test.json").exists() or (self.case / "point-color-mcp-test.json").exists():
            if (self.case / "config/io.github.CyberTimon.RapidRAW/mcp-endpoint.json").exists():
                raise RuntimeError("Endpoint file survived clean app exit")
            self.step("endpoint removed on app exit", {"endpoint_exists": False})
        if hasattr(self, "background_pid"):
            def background_gone():
                path = Path(f"/proc/{self.background_pid}/stat")
                return not path.exists() or path.read_text().rsplit(") ", 1)[1].startswith("Z")
            wait_for(background_gone, "PTY background process cleanup", 10)
            self.step("PTY background process removed on app quit", {"pid": self.background_pid})
        native_errors = [line for line in (self.case / "app.log").read_text().splitlines()
                         if re.search(r"\[ERROR\]|CRITICAL|panicked at|Segmentation fault", line)]
        if hasattr(self, "expected_crs_refusal_error"):
            pattern = r"\d{4}-\d{2}-\d{2} \d{2}:\d{2}:\d{2} \[ERROR\] \[frontend\] " + re.escape(self.expected_crs_refusal_error)
            expected = [line for line in native_errors if re.fullmatch(pattern, line)]
            if len(expected) != 1:
                raise RuntimeError("Expected exactly one native log entry for the verified CRS refusal")
            native_errors.remove(expected[0])
            self.step("verified CRS refusal logged exactly once", {"entry": expected[0]})
        if native_errors:
            raise RuntimeError("Native errors: " + str(native_errors))
        self.step("clean exit and no frontend/native errors", {"exit_code": app.returncode})
        self.result["passed"] = True

    def close(self):
        for process in reversed(self.processes):
            if process.poll() is None:
                os.killpg(process.pid, signal.SIGTERM)
                try:
                    process.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    os.killpg(process.pid, signal.SIGKILL)
                    process.wait()


def launch(args):
    case = args.out.resolve()
    if "samples" not in case.parts:
        raise RuntimeError("Keep all photos and captures in a samples/ directory")
    case.mkdir(parents=True, exist_ok=False)
    raw = args.raw_dir.resolve() / FIXTURE
    corpus = json.loads((ROOT / "rapidroom/regression/corpus.json").read_text())
    expected = next(f["sha256"] for f in corpus["files"] if f["file"] == FIXTURE)
    guard = {"sha256": sha(raw), "mtime_ns": raw.stat().st_mtime_ns}
    if guard["sha256"] != expected:
        raise RuntimeError("Fixture differs from the published CC0 corpus")
    env = os.environ.copy()
    env["PYTHONDONTWRITEBYTECODE"] = "1"
    if args.mcp_clients and not args.crop_noop and not args.point_color_mcp and not args.mask_probe and not args.lightroom_import:
        # Resolve version-manager wrappers before isolating the app's XDG paths.
        for name in ("claude", "codex"):
            binary = shutil.which(name)
            if shutil.which("mise"):
                resolved = subprocess.run(["mise", "which", name], capture_output=True, text=True)
                if resolved.returncode == 0:
                    binary = resolved.stdout.strip()
            if not binary or not Path(binary).is_file() or not os.access(binary, os.X_OK):
                raise RuntimeError("Installed client unavailable: " + name)
            env["RAPIDROOM_TEST_" + name.upper() + "_BIN"] = str(Path(binary).resolve())
    for key, folder in (("XDG_DATA_HOME", "data"), ("XDG_CONFIG_HOME", "config"),
                        ("XDG_CACHE_HOME", "cache"), ("XDG_STATE_HOME", "state")):
        (case / folder).mkdir(mode=0o700)
        env[key] = str(case / folder)
    runtime = Path("/run/user") / str(os.getuid()) / ("rr-smoke-" + str(time.time_ns()))
    runtime.mkdir(mode=0o700)
    (case / "runtime-path.txt").write_text(str(runtime) + "\n")
    env["XDG_RUNTIME_DIR"] = str(runtime)
    for key in ("DISPLAY", "XAUTHORITY", "DBUS_SESSION_BUS_ADDRESS"):
        env.pop(key, None)
    env.update(WAYLAND_DISPLAY="rapidroom-smoke", GDK_BACKEND="wayland",
               XDG_CURRENT_DESKTOP="WESTON", QT_QPA_PLATFORM="wayland",
               SDL_VIDEODRIVER="wayland", GIO_USE_VFS="local", NO_AT_BRIDGE="1")
    (case / "input").mkdir()
    shutil.copy2(raw, case / "input/smoke.ARW")
    if args.saved_history:
        save(case / "saved-history-test.json", {"issue": 306})
    if args.compare_modes:
        save(case / "compare-modes-test.json", {"issue": 492, "upstream_modes": True})
    if args.culling_precision:
        from culling_precision import prepare
        prepare(case)
    if args.jpeg_metadata:
        from jpeg_metadata import prepare
        prepare(case)
    if args.compare_read_only:
        for name in ("compare-uncached.ARW", "compare-legacy.ARW", "compare-auto.ARW", "compare-healing.ARW"):
            shutil.copy2(raw, case / "input" / name)
        save(case / "input/compare-legacy.ARW.rrdata", {"adjustments": {"exposure": 0},
             "unknown": {"mustStay": True}})
        save(case / "input/compare-legacy.ARW.rrexif", {"Make": "SONY", "Model": "ILCE-7CM2"})
        save(case / "input/compare-auto.ARW.rrdata", {"adjustments": {"lensCorrectionMode": "auto",
             "cameraLensCorrectionVersion": 1}, "exif": {"Make": "SONY", "Model": "ILCE-7CM2"},
             "unknown": {"mustStay": True}})
        save(case / "input/compare-healing.ARW.rrdata", {"adjustments": {"lensCorrectionMode": "auto",
             "cameraLensCorrectionVersion": 1}, "unknown": {"healingControl": True}})
        save(case / "compare-read-only-test.json", {"issue": 358, "real_native_render": True,
              "invariants": ["bytes", "mtime", "unknown_fields", "legacy_rrexif"]})
    if args.atomic_exports:
        save(case / "atomic-exports-test.json", {"issue": 326, "io_mocked": False})
    if args.file_transfers:
        from file_transfers import prepare_transfers
        prepare_transfers(case)
    if args.filter_chips:
        from filter_chips import prepare_filter_chips
        prepare_filter_chips(case)
        save(case / "filter-chips-test.json", {"issue": 312, "owned_synthetic_jpegs": 3})
    if args.zoom:
        zoom_raw = args.raw_dir.resolve() / "sony-a7c2-33mp-compressed.ARW"
        zoom_expected = next(f["sha256"] for f in corpus["files"] if f["file"] == zoom_raw.name)
        if sha(zoom_raw) != zoom_expected:
            raise RuntimeError("Mixed-resolution zoom fixture differs from CC0 corpus")
        shutil.copy2(zoom_raw, case / "input/zoom-33mp.ARW")
        save(case / "zoom-fixture.json", {"file": zoom_raw.name, "sha256": zoom_expected})
        save(case / "zoom-test.json", {"issue": 142, "viewport": [WIDTH, HEIGHT]})
        wheel_source = ROOT / "rapidroom/validation/native-ui/native_wheel.c"
        flags = shlex.split(subprocess.check_output(
            ["pkg-config", "--cflags", "--libs", "gtk+-3.0", "webkit2gtk-4.1"], text=True))
        subprocess.run(["cc", "-shared", "-fPIC", "-Wall", "-Wextra", "-Werror",
                        str(wheel_source), "-o", str(case / "native-wheel.so"), *flags], check=True)
        save(case / "native-wheel-injector.json", {"source_sha256": sha(wheel_source),
             "library_sha256": sha(case / "native-wheel.so"), "method": "GTK GDK_SCROLL_UP/DOWN through gtk_widget_event(WebView)"})
    if args.af_points:
        save(case / "af-points-test.json", {"issue": 634, "fixture": FIXTURE})
    if args.point_color:
        save(case / "point-color-test.json", {"issue": 160})
    if args.point_color_mcp:
        save(case / "point-color-mcp-test.json", {"issue": 160, "real_model_requests": False})
    if args.stacks:
        from stacks import prepare_stacks
        prepare_stacks(case)
        save(case / "stacks-test.json", {"issue": 86, "owned_synthetic_jpegs": 3})
    if args.palette:
        save(case / "palette-test.json", {"issue": 162, "real_model_requests": False})
    if args.mask_drop:
        save(case / "mask-drop-test.json", {"issue": 204, "event": "synthetic DndContext onDragEnd"})
    if args.dock_layout:
        save(case / "dock-layout-test.json", {"issues": [145, 146], "viewport": [WIDTH, HEIGHT]})
        for index in range(1, 24):
            shutil.copy2(raw, case / f"input/smoke-{index:02d}.ARW")
    if args.mcp_skill:
        save(case / "mcp-skill-test.json", {"issue": 118, "real_model_requests": True, "source_checkout": str(args.skill_source.resolve())})
    if args.mcp_measure:
        save(case / "mcp-measure-test.json", {"issue": 117, "real_model_requests": True})
    if args.mcp_revisions:
        save(case / "mcp-revisions-test.json", {"issue": 148, "real_model_requests": True})
    if args.lightroom:
        save(case / "lightroom-test.json", {"issue":157})
    if args.mcp_compact or args.mcp_compact_baseline:
        save(case / "mcp-compact-test.json", {"issue": 147, "baseline": args.mcp_compact_baseline, "real_model_requests": not args.mcp_compact_baseline})
    if args.mcp_masks:
        save(case / "mcp-masks-test.json", {"issue": 150, "real_model_requests": True})
    if args.mcp_history:
        save(case / "mcp-history-test.json", {"issue": 115, "real_model_requests": True})
    if args.mcp_packaging:
        save(case / "mcp-packaging-test.json", {"issue": 135, "control_default": False})
    if args.print_proof_profile:
        (case / "profiles").mkdir()
        proof = args.print_proof_profile.resolve()
        output = args.print_export_profile.resolve()
        shutil.copy2(proof, case / "profiles/proof.icc")
        shutil.copy2(output, case / "profiles/output.icc")
        save(case / "print-proof-test.json", {"issue": 122, "proof_sha256": sha(proof), "output_sha256": sha(output)})
    if args.style_stack:
        save(case / "style-stack-test.json", {"issue": 378, "io_mocked": False})
    if args.presets:
        save(case / "presets-test.json", {"issue": 169})
    if args.lightroom_ai_masks:
        fixture=args.lightroom_ai_masks.resolve()
        data=fixture.read_bytes()
        if data[:4]!=b"ACR\0" or len(data)>16*1024*1024: raise RuntimeError("Expected a bounded synthetic ACR fixture")
        shutil.copy2(fixture,case / "input/smoke.acr")
        save(case / "lightroom-ai-masks-test.json", {"digest":data[20:36].hex().upper(),"real_model_requests":False})
    if args.xmp_photo_policy:
        save(case / "xmp-photo-policy-test.json", {"issue": 218, "real_model_requests": False})
    if args.lightroom_import:
        save(case / "lightroom-import-test.json", {"issues": [214, 215], "real_model_requests": False})
    if args.crs_interop:
        save(case / "crs-interop-test.json", {"issue": 161, "real_model_requests": False})
    if args.untrusted_text:
        save(case / "untrusted-text-test.json", {"issue": 165, "real_model_requests": False})
    if args.crop_noop:
        save(case / "crop-noop-test.json", {"issue": 149, "real_model_requests": False})
    if args.mask_probe:
        save(case / "mask-probe-test.json", {"issue": 629, "real_model_requests": bool(args.probe_photos),
             "photos": str(args.probe_photos.resolve()) if args.probe_photos else None})
    if args.mcp_clients:
        if not args.crop_noop and not args.mask_probe and not args.mcp_compact_baseline and not args.point_color_mcp and not args.untrusted_text and not args.crs_interop and not args.lightroom_ai_masks and not args.xmp_photo_policy and not args.lightroom_import:
            save(case / "mcp-clients-test.json", {"clients": ["claude", "codex"], "real_model_requests": True})
        with socket.socket() as sock:
            sock.bind(("127.0.0.1", 0))
            env["RAPIDRAW_MCP_PORT"] = str(sock.getsockname()[1])
    settings = case / "data/io.github.CyberTimon.RapidRAW"
    settings.mkdir()
    save(settings / "settings.json", {"rootFolders": [str(case / "input")],
         "lastRootPath": str(case / "input"), "language": "en", "useWgpuRenderer": False,
         "editorPreviewResolution": 1280, "decorations": False,
         "mcpEnabled": args.style_stack or (args.mcp_clients and not args.mcp_packaging)})
    if args.lightroom_import:
        settings_path = settings / "settings.json"
        settings_data = json.loads(settings_path.read_text())
        settings_data.update(enableXmpSync=False, createXmpIfMissing=False)
        save(settings_path, settings_data)
    if args.mcp_packaging:
        initial = json.loads((settings / "settings.json").read_text())
        initial.pop("mcpEnabled")
        save(settings / "settings.json", initial)
    if args.jpeg_metadata:
        initial = json.loads((settings / "settings.json").read_text())
        initial["enableXmpSync"] = False
        save(settings / "settings.json", initial)
    if args.terminal:
        tools = case / "tools"
        tools.mkdir()
        shell = tools / "test-shell"
        shell.write_text("#!/bin/sh\nunset ENV BASH_ENV\nHISTFILE=" + shlex.quote(str(tools / "shell-history")) + "\nPATH=" + shlex.quote(str(tools)) + ":$PATH\nexport PATH HISTFILE\nexec /bin/sh -i\n")
        shell.chmod(0o700)
        for agent in ("claude", "codex"):
            stub = tools / agent
            if args.terminal_clients:
                stub.write_text("#!/bin/sh\nexec " + shlex.quote(sys.executable) + " " +
                    shlex.quote(str(ROOT / "rapidroom/validation/native-ui/terminal_clients.py")) + " " +
                    shlex.quote(str(case)) + " " + shlex.quote(agent) + ' "$@"\n')
            else:
                stub.write_text("#!/bin/sh\nprintf '%s|%s|%s|%s\\n' " + shlex.quote(agent) + " \"$PWD\" \"$RAPIDROOM_FOLDER\" \"${RAPIDROOM_MCP_ENDPOINT:-}\" >> " + shlex.quote(str(tools / "agents.txt")) + "\nprintf 'RR_STUB_" + agent + "\\n'\n")
            stub.chmod(0o700)
        terminal = tools / "ghostty"
        terminal.write_text("#!/bin/sh\nwhile [ $# -gt 0 ]; do\ncase \"$1\" in\n--working-directory=*) cd \"${1#*=}\" || exit 1; shift;;\n-e) shift; break;;\n*) shift;;\nesac\ndone\nPATH=" + shlex.quote(str(tools)) + ":$PATH\nexport PATH\nexec \"$@\"\n")
        terminal.chmod(0o700)
        env["TERMINAL"] = str(terminal)
        # External mock exits after the fixed CLI, without opening a desktop window.
        exit_shell = tools / "exit-shell"
        exit_shell.write_text("#!/bin/sh\nexit 0\n")
        exit_shell.chmod(0o700)
        env["SHELL"] = str(exit_shell)
        data = json.loads((settings / "settings.json").read_text())
        data["terminalSettings"] = {"shell": str(shell), "startIn": "built-in"}
        save(settings / "settings.json", data)
        save(case / "terminal-test.json", {"real_assistants": args.terminal_clients, "terminal_launcher": "owned executable stub"})
    try:
        with args.lock.open("a") as lock:
            print("Waiting for native UI lock", flush=True)
            fcntl.flock(lock, fcntl.LOCK_EX)
            subprocess.run(["df", "-h", "/home"], check=True)
            if shutil.disk_usage(case).free < 25 * 1024**3:
                raise RuntimeError("Native sample stopped: less than 25 GiB free")
            (case / "engine").mkdir()
            engine = args.engine.resolve()
            source_hash = sha(engine)
            shutil.copy2(engine, case / "engine/rapidroom")
            # Accept the native build.py layout (lib next to the engine) or the
            # FHS-style pin (bin/rapidroom with ../lib/RapidRoom); copy it once.
            runtime_payload = next((candidate for candidate in (engine.parent / "lib" / "RapidRoom",
                                                                 engine.parent.parent / "lib" / "RapidRoom")
                                    if candidate.is_dir()), None)
            if runtime_payload is None:
                raise RuntimeError("Pinned engine is missing lib/RapidRoom runtime payload")
            shutil.copytree(runtime_payload, case / "lib" / "RapidRoom", symlinks=True)
            runtime_manifest = {str(path.relative_to(runtime_payload)): sha(path)
                                for path in sorted(runtime_payload.rglob("*")) if path.is_file()}
            copied_payload = case / "lib" / "RapidRoom"
            if runtime_manifest != {str(path.relative_to(copied_payload)): sha(path)
                                   for path in sorted(copied_payload.rglob("*")) if path.is_file()}:
                raise RuntimeError("Copied lib/RapidRoom runtime payload differs from pinned engine")
            if args.mcp_clients:
                adapter = engine.parent / "rapidroom-mcp-stdio"
                if not adapter.is_file():
                    raise RuntimeError("Authenticated real-client test requires the pinned stdio adapter")
                shutil.copy2(adapter, case / "engine/rapidroom-mcp-stdio")
                adapter_hash = sha(adapter)
                if sha(case / "engine/rapidroom-mcp-stdio") != adapter_hash:
                    raise RuntimeError("Pinned stdio adapter copy differs")
            if sha(case / "engine/rapidroom") != source_hash:
                raise RuntimeError("Engine changed while pinning")
            save(case / "environment.json", {"engine_source": str(engine), "engine_sha256": source_hash,
                 "fixture": FIXTURE, "fixture_guard": guard, "compositor": "Weston headless GL",
                 "weston_version": subprocess.check_output(["weston", "--version"], text=True).strip(),
                 "driver": "tauri-plugin-wdio-webdriver 1.4.0", "viewport": [WIDTH, HEIGHT],
                 "harness_sha256": sha(Path(__file__).resolve()), "runtime_payload": runtime_manifest})
            with (case / "session-bus.log").open("w") as log:
                result = subprocess.run(["nice", "-n", "10", "dbus-run-session", "--", sys.executable,
                                         str(Path(__file__).resolve()), "--inside", str(case)],
                                        env=env, stdout=log, stderr=subprocess.STDOUT)
            if {"sha256": sha(raw), "mtime_ns": raw.stat().st_mtime_ns} != guard:
                raise RuntimeError("Original fixture was changed")
            if sha(engine) != source_hash:
                raise RuntimeError("Source engine changed during the locked test")
            if args.mcp_clients and (sha(adapter) != adapter_hash or sha(case / "engine/rapidroom-mcp-stdio") != adapter_hash):
                raise RuntimeError("Source stdio adapter changed during the locked test")
            save(case / "source-guards.json", {"fixture_unchanged": True, "engine_unchanged": True})
            print("Native UI result: " + str(case / "result.json"), flush=True)
            return result.returncode
    finally:
        for name in ("doc", "gvfs"):
            subprocess.run(["fusermount3", "-uz", str(runtime / name)], capture_output=True)
        shutil.rmtree(runtime)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--engine", type=Path)
    parser.add_argument("--raw-dir", type=Path)
    parser.add_argument("--out", type=Path)
    parser.add_argument("--lock", type=Path, default=Path("/tmp/rapidroom-build.lock"))
    parser.add_argument("--lightroom", action="store_true", help="Check optional Lightroom workspace, keymap and snapshots")
    parser.add_argument("--atomic-exports", action="store_true", help="Check real default/overwrite exports and complete final JPEG visibility")
    parser.add_argument("--file-transfers", action="store_true", help="Check native collision-safe copies/imports, paired sidecars and visible summaries")
    parser.add_argument("--filter-chips", action="store_true", help="Native numeric/text chip editing, Escape, Backspace, arrows and independent x-delete")
    parser.add_argument("--dock-layout", action="store_true", help="Check stepped dock resize overlap and compact terminal controls (implies --terminal)")
    parser.add_argument("--terminal", action="store_true", help="Exercise terminal docking/PTY and owned CLI/terminal stubs")
    parser.add_argument("--mcp-clients", action="store_true", help="Run installed real Claude Code and Codex clients")
    parser.add_argument("--terminal-clients", action="store_true", help="Use real clients from both terminal launch paths (implies --terminal --mcp-clients)")
    parser.add_argument("--mcp-masks", action="store_true", help="Actual-client single-mask add, sibling preservation, nested defaults, history and sidecars")
    parser.add_argument("--mcp-history", action="store_true", help="Run actual-client labelled history/schema/preview scenario (implies --mcp-clients)")
    parser.add_argument("--mcp-packaging", action="store_true", help="Verify default-off, launch consent, runtime toggle and real registered clients")
    parser.add_argument("--mcp-skill", action="store_true", help="Fresh Claude session with only the plugin/MCP: grade, compare, export and explain source")
    parser.add_argument("--skill-source", type=Path, help="Clean checkout matching the pinned app sourceCommit for the skill source explanation")
    parser.add_argument("--mcp-measure", action="store_true", help="Run read-only measurement/comparison scenario (implies --mcp-clients)")
    parser.add_argument("--mcp-revisions", action="store_true", help="Real clients read latest state across a GUI edit and receive strict stale-write details")
    parser.add_argument("--mcp-compact", action="store_true", help="Measure three-mask compact payloads and verify real clients with local schemas")
    parser.add_argument("--mcp-compact-baseline", action="store_true", help="Capture old three-mask payload bytes without real model requests")
    parser.add_argument("--point-color-mcp", action="store_true", help="Check Point Color through authenticated local MCP and the public UI, without model requests")
    parser.add_argument("--point-color", action="store_true", help="Pick a Point Color and verify zero-shift pixels, shifts and Undo")
    parser.add_argument("--mask-probe", action="store_true", help="Check sub-mask add/subtract/intersect composition through private MCP reads; with --probe-photos also render AI masks")
    parser.add_argument("--probe-photos", type=Path, help="Folder of photos copied into the owned case for --mask-probe AI mask renders")
    parser.add_argument("--crop-noop", action="store_true", help="Check native crop history/revision/sidecars with private MCP reads; no model requests")
    parser.add_argument("--compare-read-only", action="store_true", help="Check real Original/pinned comparison rendering never writes sidecars or legacy EXIF")
    parser.add_argument("--zoom", action="store_true", help="Check wheel stops, continuous pinch and common zoom ceiling")
    parser.add_argument("--viewport", type=int, nargs=2, metavar=("WIDTH", "HEIGHT"), help="Zoom-test native viewport")
    parser.add_argument("--print-proof-profile", type=Path, help="Local printer/paper ICC for proof on/off native checks")
    parser.add_argument("--print-export-profile", type=Path, help="Local RGB ICC for native export conversion checks")
    parser.add_argument("--style-stack", action="store_true", help="Check ordered Style stack, manual edits, shared MCP, Undo and reload")
    parser.add_argument("--presets", action="store_true", help="Check grouped preset search, hover, Amount and creation")
    parser.add_argument("--saved-history", action="store_true", help="Check saved History, snapshots, branching, numeric labels and a WebView restart")
    parser.add_argument("--compare-modes", action="store_true", help="Check upstream compare modes, persisted selection and zoom preservation")
    parser.add_argument("--culling-precision", action="store_true", help="Compare automatic-lens ordinary/Culling IPC renders beyond the three-photo f32 window")
    parser.add_argument("--jpeg-metadata", action="store_true", help="Check opt-in JPEG culling writes and Undo with independent ExifTool/pixel checks")
    parser.add_argument("--lightroom-ai-masks", type=Path, help="Import an authored synthetic ACR fixture and verify named refusals without model requests")
    parser.add_argument("--xmp-photo-policy", action="store_true", help="Synthetic photo AlreadyApplied, pending draft/history and reusable preset checks")
    parser.add_argument("--lightroom-import", action="store_true", help="Exercise public Lightroom photo import defaults, parametric curves, and GUI Undo")
    parser.add_argument("--crs-interop", action="store_true", help="Check public CRS import and XML safety without model requests")
    parser.add_argument("--mask-drop", action="store_true", help="Check mask creation drop insertion on a sub-mask row")
    parser.add_argument("--untrusted-text", action="store_true", help="Check hostile descriptive text against real authenticated MCP without model requests")
    parser.add_argument("--stacks", action="store_true", help="Manual and capture-time stacks, sidecars, cover and native grid/filmstrip")
    parser.add_argument("--af-points", action="store_true", help="Press H for the AF overlay on the CC0 ILCE-7CM2 photo, then off; the preview pixels must not change")
    parser.add_argument("--palette", action="store_true", help="Keyboard-only palette edits, aliases, preview/cancel and Undo")
    parser.add_argument("--inside", type=Path, help=argparse.SUPPRESS)
    args = parser.parse_args()
    if bool(args.print_proof_profile) != bool(args.print_export_profile):
        parser.error("Both --print-proof-profile and --print-export-profile are required together")
    global WIDTH, HEIGHT
    if args.viewport:
        if not args.zoom or min(args.viewport) < 700:
            parser.error("--viewport requires --zoom and dimensions >= 700")
        WIDTH, HEIGHT = args.viewport
    if args.dock_layout:
        args.terminal = True
        WIDTH, HEIGHT = 1800, 1048
    if args.point_color_mcp:
        args.point_color = args.mcp_clients = True
    if args.mcp_skill or args.mcp_masks or args.mcp_history or args.mcp_measure or args.mcp_revisions or args.mcp_compact or args.mcp_compact_baseline or args.crop_noop or args.mask_probe or args.untrusted_text or args.crs_interop or args.lightroom_ai_masks or args.xmp_photo_policy or args.lightroom_import:
        args.mcp_clients = True
    if args.mcp_skill and (not args.skill_source or not args.skill_source.is_dir()):
        parser.error("--mcp-skill requires --skill-source matching the pinned app commit")
    if args.mcp_packaging:
        args.terminal_clients = True
    if args.terminal_clients:
        args.terminal = args.mcp_clients = True
    if args.inside:
        case = args.inside.resolve()
        if (case / "dock-layout-test.json").exists():
            WIDTH, HEIGHT = json.loads((case / "dock-layout-test.json").read_text())["viewport"]
        if (case / "zoom-test.json").exists():
            WIDTH, HEIGHT = json.loads((case / "zoom-test.json").read_text())["viewport"]
        runtime = Path((case / "runtime-path.txt").read_text().strip())
        if runtime.parent != Path("/run/user") / str(os.getuid()) or not runtime.name.startswith("rr-smoke-"):
            raise RuntimeError("Unexpected private runtime path")
        if os.environ.get("XDG_RUNTIME_DIR") != str(runtime):
            raise RuntimeError("Private runtime mismatch")
        smoke = Smoke(case)
        try:
            smoke.run()
            return 0
        except Exception as error:
            smoke.result["failure"] = str(error)
            if smoke.url:
                try:
                    smoke.snapshot("failure")
                    smoke.capture("failure")
                except Exception as capture_error:
                    smoke.result["failure_capture_error"] = str(capture_error)
            print("FAIL " + str(error), flush=True)
            return 1
        finally:
            smoke.close()
            save(case / "result.json", smoke.result)
    if not all((args.engine, args.raw_dir, args.out)):
        parser.error("--engine, --raw-dir and --out are required")
    return launch(args)


if __name__ == "__main__":
    sys.exit(main())
