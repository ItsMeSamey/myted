#!/usr/bin/env python3
"""Ordinary release MyTed keyboard/save regression, in private MyWM only."""
import argparse, hashlib, os, pathlib, re, shutil, sys, time
sys.path.insert(0, "/source/myfm-tests")
from native_myfm_dnd import Desktop, wait

ap=argparse.ArgumentParser()
ap.add_argument("--root",type=pathlib.Path,required=True)
ap.add_argument("--myted",type=pathlib.Path,required=True)
ap.add_argument("--wm",type=pathlib.Path,required=True)
ap.add_argument("--weston",type=pathlib.Path,required=True)
ap.add_argument("--mode",choices=("old","fixed"),required=True)
ap.add_argument("--kind",choices=("normal","mapped"),required=True)
for k in ("pid","mnt","net"):ap.add_argument("--parent-"+k,required=True)
a=ap.parse_args();root=a.root
assert root.resolve()==root and not any(root.iterdir())
for k in ("pid","mnt","net"):assert os.readlink("/proc/self/ns/"+k)!=getattr(a,"parent_"+k)
assert not any(pathlib.Path(x).exists() for x in ("/dev/dri","/dev/nvidiactl","/dev/snd","/dev/bus/usb","/dev/fuse"))
assert re.search(r"^CapEff:\s+0+$",pathlib.Path("/proc/self/status").read_text(),re.M)
assert os.getuid()!=0
d=Desktop(root,a.wm,str(a.weston),a.parent_pid,a.parent_mnt,use_portal=False)
def key(code):
    d.ipc("key",code=code,pressed=True);time.sleep(.035)
    d.ipc("key",code=code,pressed=False);time.sleep(.10)
def chord(code,mods=(29,)):
    for mod in mods:d.ipc("key",code=mod,pressed=True)
    try:key(code)
    finally:
        for mod in reversed(mods):d.ipc("key",code=mod,pressed=False)
def digest(path):
    with path.open("rb") as f:return hashlib.file_digest(f,"sha256").hexdigest()
def stamp(path):
    s=path.stat()
    return (s.st_dev,s.st_ino,s.st_size,s.st_mtime_ns,s.st_ctime_ns)
def snapshot(name):
    capture=d.ipc("screenshot")["capture_id"]
    image=wait(lambda:d.ipc("screenshot_result",capture_id=capture).get("path"),"private screenshot "+name,4)
    shutil.copyfile(image,root/(name+".png"))
    print("PRIVATE_SCREENSHOT",name,flush=True)
try:
    base=root/"client";base.mkdir(mode=0o700);env=dict(d.env,WAYLAND_DEBUG="client")
    for k,name in (("HOME","home"),("XDG_CONFIG_HOME","config"),("XDG_DATA_HOME","data"),("XDG_CACHE_HOME","cache"),("XDG_STATE_HOME","state"),("TMPDIR","tmp")):
        dest=base/name;dest.mkdir(mode=0o700);env[k]=str(dest)
    docs=base/"documents";docs.mkdir(mode=0o700)
    path=docs/"fixture.txt"
    if a.kind=="mapped":
        data=b"abc def\n"*(256*1024//8);size=33*1024*1024
        with path.open("wb") as f:f.write(data);f.truncate(size)
    else:
        data=b"abc def\r\nsecond\r\n";size=len(data);path.write_bytes(data)
    original=digest(path);before=stamp(path)
    old=set(d.windows());proc=d.launch([str(a.myted),str(path)],env,"ted")
    ident=wait(lambda:next(iter(set(d.windows())-old),None),"actual editor")
    wire=root/"ted.log"
    def log():return wire.read_text(errors="replace")
    clean='set_title("fixture.txt - MyTed")'
    dirty='set_title("fixture.txt * - MyTed")'
    def last_title():
        titles=re.findall(r'xdg_toplevel#\d+\.(set_title\("fixture\.txt(?: \*)? - MyTed"\))',log())
        return titles[-1] if titles else None
    wait(lambda:last_title()==clean and re.search(r"wl_keyboard#\d+\.enter\(",log()) and re.search(r"wl_surface#\d+\.attach\(wl_buffer#",log()),"clean real buffer+focus")
    d.ipc("focus",id=ident);time.sleep(.20)
    def enable():
        if a.kind=="mapped":chord(18,(29,42)) # Ctrl+Shift+E
        chord(102) # Ctrl+Home
    def edited_revert():
        enable();key(45) # X
        wait(lambda:last_title()==dirty,"real dirty title after insertion")
        key(14) # Backspace: identical bytes but another edit node
        time.sleep(.20)
        assert last_title()==dirty
    edited_revert()
    assert stamp(path)==before and digest(path)==original
    start=len(log());chord(31) # Ctrl+S
    wait(lambda:clean in log()[start:] and last_title()==clean,"actual clean save")
    after=stamp(path)
    assert digest(path)==original and path.stat().st_size==size
    assert (after==before)==(a.mode=="fixed"),(before,after)
    assert list(docs.iterdir())==[path]
    print("NATIVE_DIRTY_IDENTICAL_"+a.kind.upper()+"_"+a.mode.upper()+"_PASS content exact, inode/timestamps "+("retained" if a.mode=="fixed" else "replaced"),flush=True)
    if a.kind=="mapped":
        # A real write to a w+x-only directory succeeds, but opening the
        # directory for sync fails for the ordinary UID. The new UI must
        # retain the committed frame owner, show the warning, and be clean.
        enable();key(45);wait(lambda:last_title()==dirty,"mapped dirty changed page")
        docs.chmod(0o300)
        try:
            try:
                list(docs.iterdir());raise AssertionError("directory readable")
            except PermissionError: pass
            start=len(log());chord(31)
            wait(lambda:path.stat().st_size==size+1,"actual committed page write")
            with path.open("rb") as f:assert f.read(17)==b"x"+data[:16]
            expected=hashlib.sha256();expected.update(b"x");expected.update(data)
            remaining=size-len(data)
            while remaining:
                n=min(remaining,1024*1024);expected.update(bytes(n));remaining-=n
            assert digest(path)==expected.hexdigest()
            if a.mode=="fixed":
                wait(lambda:clean in log()[start:] and last_title()==clean,"committed warning leaves clean owner")
            else:
                assert last_title()==dirty
            time.sleep(.25);snapshot("durability-warning")
        finally:docs.chmod(0o700)
        assert list(docs.iterdir())==[path]
        print("NATIVE_MAPPED_POSTCOMMIT_"+a.mode.upper()+"_PASS replacement exact, "+("clean owner" if a.mode=="fixed" else "false dirty failure"),flush=True)
        if a.mode=="old":return_code="done"
        else:
            saved=stamp(path);chord(31);time.sleep(.25)
            assert stamp(path)==saved and last_title()==clean
            print("NATIVE_MAPPED_POSTCOMMIT_CLEAN_RETRY_NO_WRITE_PASS",flush=True)
    if not (a.kind=="mapped" and a.mode=="old"):
        # Revert inside the editor but replace one saved byte externally.
        # A same-byte shortcut may never authorize a stale overwrite.
        edited_revert()
        with path.open("r+b") as f:f.write(b"Z")
        os.utime(path,ns=(path.stat().st_atime_ns,1234567890000000000))
        external=stamp(path);changed=digest(path)
        start=len(log());chord(31)
        if a.kind=="normal":
            def modal():
                t=log()[start:];m=re.search(r'xdg_toplevel#(\d+)\.set_title\("File changed"\)',t)
                return m.group(1) if m and re.search(r'xdg_toplevel#'+m.group(1)+r'\.configure\(',t[m.end():]) else None
            role=wait(modal,"actual conflict modal")
            assert stamp(path)==external and digest(path)==changed
            key(1);wait(lambda:re.search(r'xdg_toplevel#'+role+r'\.destroy\(',log()[start:]),"close conflict")
            assert last_title()==dirty
        else:
            time.sleep(.3);snapshot("mapped-stale-warning")
            assert last_title()==dirty
        assert stamp(path)==external and digest(path)==changed and list(docs.iterdir())==[path]
        print("NATIVE_STALE_"+a.kind.upper()+"_"+a.mode.upper()+"_PROTECTED_PASS",flush=True)
    assert proc.poll() is None and ident in d.windows()
finally:
    d.close()
