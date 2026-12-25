"""macOS: while a render runs the Mac does not go to sleep by itself (caffeinate -i, tied to TRender+'s pid) and App Nap
leaves TRender+ alone (an NSProcessInfo activity); its Nuke processes never keep the background priority a napped
TRender+ would pass on. When the render ends, or is stopped, both let go. Elsewhere nothing is started."""
import subprocess
from common import *

jk, app = start({"processes": 2, "threads": 1, "chunk_auto": False, "chunk_size": 4})

if sys.platform != "darwin":
    say("Not macOS: KeepAwake starts nothing")
    check("nothing", jk.KeepAwake().set(True) is False and jk.MacActivity().set(True) is False)

    finish()


def assertions():
    return subprocess.run(["pmset", "-g", "assertions"], capture_output=True, text=True).stdout.splitlines()


def held():
    return [l for l in assertions() if "caffeinate" in l and "PreventUserIdleSystemSleep" in l]


def activity():
    return [l for l in assertions() if "TRender+ is rendering" in l and "pid %d" % os.getpid() in l]


def pri(pid):
    return subprocess.run(["ps", "-o", "pri=", "-p", str(pid)], capture_output=True, text=True).stdout.strip()


import ctypes

libc = ctypes.CDLL(None)
say("0. TRender+ in the background (as App Nap puts it): priority 4")
libc.setpriority(4, 0, 0x1000)  # PRIO_DARWIN_PROCESS, this process, PRIO_DARWIN_BG
check("this TRender+ at 4", pri(os.getpid()) == "4", pri(os.getpid()))

say("1. A render holds the Mac awake")
job = make_job("sh010", 1001, 1024, env={"FAKE_SECS": "0.3"})
win = jk.MainWindow(job)
e = win.engine
m = win.manager
check("not before it starts", m.awake.proc is None)
win._start()
wait(lambda: e.state == "rendering" and m.awake.proc is not None, 30)
p = m.awake.proc
check("caffeinate runs while it renders", p is not None and p.poll() is None)
args = subprocess.run(["ps", "-o", "args=", "-p", str(p.pid)], capture_output=True, text=True).stdout.strip() if p else ""
check("idle sleep off, tied to TRender+'s pid", args == "/usr/bin/caffeinate -i -w %d" % os.getpid(), args)
check("macOS lists it", wait(lambda: bool(held()), 5), held())
check("the Log says so", log_lines(e, "does not go to sleep"))
check("App Nap: macOS lists TRender+'s activity", activity() and m.activity.token, assertions())
wait(lambda: any(x.state == "busy" for x in e.workers.values()), 30)
w = next(iter(e.workers.values()))
check("each Nuke process leaves it: the normal priority", all(pri(x.proc.pid) == "31" for x in e.workers.values()),
      [pri(x.proc.pid) for x in e.workers.values()])
w.log.flush()
check("its log says so", "background priority (App Nap) off" in open(w.log_path).read())

libc.setpriority(4, 0, 0)  # this TRender+ back to normal
say("2. Stop: the Mac may sleep again")
win._stop()
wait(lambda: m.awake.proc is None, 10)
check("caffeinate ended", m.awake.proc is None and p.poll() is not None)
check("the activity ended", m.activity.token is None and wait(lambda: not activity(), 5), activity())

say("3. A render that ends by itself lets it go too")
answer("Only missing")
win._start()
wait(lambda: m.awake.proc is not None, 30)
p = m.awake.proc
check("awake again", p is not None and p.poll() is None)
wait(lambda: e.state == "done", 120)
pump(1)
check("done: caffeinate ended", e.state == "done" and m.awake.proc is None and p.poll() is not None, (e.state, m.awake.proc))
finish()
