import argparse, hashlib, json, os, pathlib, re, sys, time
sys.path.insert(0, "/source/myfm-tests")
from native_myfm_dnd import Desktop, wait

p=argparse.ArgumentParser()
p.add_argument('--root',type=pathlib.Path,required=True)
p.add_argument('--myted',type=pathlib.Path,required=True)
p.add_argument('--wm',type=pathlib.Path,required=True)
p.add_argument('--weston',type=pathlib.Path,required=True)
p.add_argument('--mode',choices=['old','fixed'],required=True)
for kind in ('pid','mnt','net'): p.add_argument('--parent-'+kind,required=True)
a=p.parse_args()
root=a.root
assert root.is_absolute() and root.resolve()==root and root.is_dir() and not any(root.iterdir())
for kind in ('pid','mnt','net'):
    assert os.readlink('/proc/self/ns/'+kind)!=getattr(a,'parent_'+kind)
assert not any(pathlib.Path(x).exists() for x in ('/dev/dri','/dev/nvidiactl','/dev/snd','/dev/bus/usb','/dev/fuse'))
d=Desktop(root,a.wm,str(a.weston),a.parent_pid,a.parent_mnt,use_portal=False)
def key(code):
    d.ipc('key',code=code,pressed=True); time.sleep(.04)
    d.ipc('key',code=code,pressed=False); time.sleep(.10)
def chord(mod,code):
    d.ipc('key',code=mod,pressed=True)
    try:key(code)
    finally:d.ipc('key',code=mod,pressed=False)
def digest(path):
    with path.open('rb') as f:return hashlib.file_digest(f,'sha256').hexdigest()
try:
    base=root/'client';base.mkdir(mode=0o700)
    env=dict(d.env,WAYLAND_DEBUG='client')
    for k,name in (('HOME','home'),('XDG_CONFIG_HOME','config'),('XDG_DATA_HOME','data'),
                   ('XDG_CACHE_HOME','cache'),('XDG_STATE_HOME','state'),('TMPDIR','tmp')):
        path=base/name;path.mkdir(mode=0o700);env[k]=str(path)
    path=base/'unicode-cursors.txt'
    # 256 non-overlapping same-line targets in a 65K UTF-16 line with
    # unrelated emoji/combining marks throughout. Only the target emoji
    # may be removed. Both old/fixed must produce exactly identical bytes.
    filler="word😀 e\u0301 "*25
    text=("x😀 "+filler)*256
    expected=("x "+filler)*256
    path.write_bytes(text.encode())
    baseline=digest(path)
    session=base/'state/myted/session.json';session.parent.mkdir(mode=0o700)
    session.write_text(json.dumps({'documents':[{
      'path':str(path),'name':path.name,'encoding':'UTF-8','newline':'LF',
      'baseline':baseline,'dirty':True,'text':text,'cursor':0,'syntax':'Plain Text','large':False
    }],'active':0}))
    old=set(d.windows())
    proc=d.launch([str(a.myted)],env,'ted')
    ident=wait(lambda:next(iter(set(d.windows())-old),None),'real restored editor surface')
    wire=root/'ted.log'
    def log():return wire.read_text(errors='replace')
    wait(lambda:'wl_keyboard#' in log() and re.search(r'wl_keyboard#\d+\.enter\(',log())
         and re.search(r'wl_surface#\d+\.attach\(wl_buffer#',log()),'real editor attached buffer and keyboard enter')
    d.ipc('focus',id=ident)
    time.sleep(.25)
    # Native keys only: select exactly x, select all x occurrences, move
    # all carets left by word then right by one character to the emoji,
    # Delete, save. The final bytes prove actual UI-to-planner routing.
    chord(42,106) # Shift+Right
    chord(56,61)  # Alt+F3
    chord(29,105) # Ctrl+Left
    key(106)      # Right
    key(111)      # Delete
    chord(29,31)  # Ctrl+S
    wait(lambda:path.stat().st_size==len(expected.encode()) and path.read_bytes()==expected.encode(),
         'actual multi-caret Delete saved all 256 target emoji removals')
    assert proc.poll() is None and ident in d.windows()
    assert digest(path)==hashlib.sha256(expected.encode()).hexdigest()
    print(f'NATIVE_MyTED_BOUNDARY_BATCH_{a.mode.upper()}_PASS exact 256 target removals, untouched Unicode filler, SHA={digest(path)}',flush=True)
finally:
    d.close()

