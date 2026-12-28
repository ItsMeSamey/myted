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
    d.ipc('key',code=code,pressed=False); time.sleep(.06)
def chord(code):
    d.ipc('key',code=29,pressed=True)
    try:key(code)
    finally:d.ipc('key',code=29,pressed=False)
def digest(path):
    with path.open('rb') as f:return hashlib.file_digest(f,'sha256').hexdigest()
try:
    base=root/'client';base.mkdir(mode=0o700)
    env=dict(d.env,WAYLAND_DEBUG='client')
    for k,name in (('HOME','home'),('XDG_CONFIG_HOME','config'),('XDG_DATA_HOME','data'),
                   ('XDG_CACHE_HOME','cache'),('XDG_STATE_HOME','state'),('TMPDIR','tmp')):
        path=base/name;path.mkdir(mode=0o700);env[k]=str(path)
    path=base/'sparse-recovery.txt'
    size=32*1024*1024+1
    with path.open('wb') as f:f.truncate(size)
    baseline=digest(path)
    text="private recovered content\n"
    session=base/'state/myted/session.json';session.parent.mkdir(mode=0o700)
    # The recovery file is a synthetic complete base. Dirty text can differ
    # radically from the last saved baseline after an edit/delete.
    session.write_text(json.dumps({'documents':[{
      'path':str(path),'name':path.name,'encoding':'UTF-8','newline':'LF',
      'baseline':baseline,'saved_len':size,'dirty':True,'text':text,
      'cursor':0,'syntax':'Plain Text','large':False
    }],'active':0}))
    old=set(d.windows())
    proc=d.launch([str(a.myted)],env,'ted')
    ident=wait(lambda:next(iter(set(d.windows())-old),None),'real restored editor surface')
    wire=root/'ted.log'
    def log():return wire.read_text(errors='replace')
    wait(lambda:'wl_keyboard#' in log() and re.search(r'wl_keyboard#\d+\.enter\(',log())
         and re.search(r'wl_surface#\d+\.attach\(wl_buffer#',log()),'real editor attached buffer and keyboard enter')
    d.ipc('focus',id=ident)
    time.sleep(.15)
    start=len(log())
    chord(31) # Ctrl+S: KEY_S.
    if a.mode=='old':
        def conflict():
            l=log()[start:]
            m=re.search(r'xdg_toplevel#(\d+)\.set_title\("File changed"\)',l)
            if not m:return None
            role=m.group(1)
            return role if re.search(r'xdg_toplevel#'+role+r'\.configure\(',l[m.end():]) and re.search(r'wl_keyboard#\d+\.enter\(',l[m.end():]) else None
        role=wait(conflict,'baseline false-conflict modal')
        assert path.stat().st_size==size and digest(path)==baseline
        key(1);wait(lambda:re.search(r'xdg_toplevel#'+role+r'\.destroy\(',log()),'cancel conflict modal')
        print('NATIVE_MyTED_RECOVERED_BASELINE_OLD_FALSE_CONFLICT_PASS original unchanged',flush=True)
    else:
        wait(lambda:path.stat().st_size==len(text.encode()) and path.read_text()==text,
             'actual recovered buffer saved without conflict')
        after=log()[start:]
        assert 'set_title("File changed")' not in after
        def receipt():
            try:
                docs=json.loads(session.read_text())['documents']
                return len(docs)==1 and docs[0]['dirty'] is False and 'saved_len' not in docs[0]
            except (OSError,KeyError,ValueError):return False
        wait(receipt,'normal checkpoint omits small saved length')
        assert proc.poll() is None and ident in d.windows()
        print('NATIVE_MyTED_RECOVERED_BASELINE_FIXED_PASS real Ctrl+S saved exact bytes without false conflict; small receipt omitted',flush=True)
finally:
    d.close()
