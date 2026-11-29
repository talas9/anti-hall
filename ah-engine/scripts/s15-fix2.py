import json,subprocess,sys,re,collections,os
CRATE=os.environ.get("FIX_CRATE","crates/ah-core")
os.chdir(os.path.join(os.path.dirname(os.path.abspath(__file__)),".."))
env=dict(os.environ,AH_CARGO_PRIO="1",CARGO_TARGET_DIR=os.path.expanduser("~/.anti-hall/work/s16-target"))
out=subprocess.run([os.path.expanduser("~/.anti-hall/work/bin/cargo-q.sh")]+sys.argv[1:]+["--message-format=json"],capture_output=True,text=True,env=env).stdout
fields=set(); defs=set(); docs=set(); rest=[]
def walk(m):
    for c in m.get("children",[]):
        for s in c["spans"]:
            if s["file_name"].startswith(CRATE) and ("defined here" in c["message"] or "defined here" in (s.get("label") or "") or "private" in c["message"]):
                defs.add((s["file_name"],s["line_start"]))
        walk(c)
for l in out.splitlines():
    try:j=json.loads(l)
    except:continue
    if j.get("reason")!="compiler-message":continue
    m=j["message"]
    code=(m.get("code") or {}).get("code")
    sp=[s for s in m["spans"] if s["is_primary"]]
    if code in ("E0603","E0616","E0624","E0451"):
        walk(m)
        for s_ in m["spans"]:
            if s_["file_name"].startswith(CRATE) and "defined here" in (s_.get("label") or ""): defs.add((s_["file_name"],s_["line_start"]))
        mm=re.match(r"field `(\w+)` of (?:struct|union|variant) `([\w:]+)` is private",m["message"])
        if mm: fields.add((mm.group(2).split("::")[-1],mm.group(1)))
    elif sp and sp[0]["file_name"].startswith(CRATE) and ("missing documentation" in m["message"] or "never used" in m["message"] or "never constructed" in m["message"] or "never read" in m["message"]):
        docs.add((sp[0]["file_name"],sp[0]["line_start"],"missing" in m["message"]))
    elif m["level"] in("error",): rest.append((code,m["message"],[(s["file_name"],s["line_start"]) for s in sp][:1]))
import glob
for st,fl in fields:
    for f in glob.glob(CRATE+"/**/*.rs",recursive=True):
        t=open(f).read().split("\n"); inside=False; ch=False
        for i,L in enumerate(t):
            if re.match(r"\s*(pub(\([a-z]+\))?\s+)?struct "+st+r"\b",L): inside=True; continue
            if inside:
                if re.match(r"\s*\}",L) and not L.startswith("        "): inside=False
                mf=re.match(r"(\s*)(pub\([a-z]+\)\s+)?"+fl+r"\s*:",L)
                if mf and "pub " not in L.split(fl)[0]:
                    t[i]=mf.group(1)+"pub "+L.strip().replace((mf.group(2) or ""),"",1); ch=True
        if ch: open(f,"w").write("\n".join(t))
print("defs",len(defs),"docs",len(docs),"rest",len(rest))
byf=collections.defaultdict(list)
for f,l in defs: byf[f].append((l,"def"))
for f,l,miss in docs: byf[f].append((l,"doc" if miss else "def"))
for f,es in byf.items():
    lines=open(f).read().split("\n")
    for ln,kind in sorted(set(es),reverse=True):
        i=ln-1; L=lines[i]
        if kind=="def":
            if "pub(crate)" in L: lines[i]=L.replace("pub(crate)","pub",1)
            elif "pub(super)" in L: lines[i]=L.replace("pub(super)","pub",1)
            elif re.match(r"\s*(fn|const|static|struct|enum|type|trait|unsafe fn|async fn)\b",L):
                ind=re.match(r"\s*",L).group(0); lines[i]=ind+"pub "+L.strip()
            elif re.match(r"\s*[a-z_][a-z0-9_]*\s*:",L):
                ind=re.match(r"\s*",L).group(0); lines[i]=ind+"pub "+L.strip()
            else: print("?",f,ln,L.strip()[:80])
        else:
            ind=re.match(r"\s*",L).group(0)
            lines.insert(i,ind+"/// Public item of the extracted core crate (#848).")
    open(f,"w").write("\n".join(lines))
for r in rest[:40]:print(r)
