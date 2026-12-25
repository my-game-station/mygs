import re,sys,statistics
for f in sys.argv[1:]:
    x=[float(m) for m in re.findall(r"max_push_gap=([\d.]+)ms", open(f).read())]
    m=[float(m) for m in re.findall(r"min_before_push=([\d.]+)ms", open(f).read())]
    print(f.split('/')[-1], "n",len(x),"gap median",statistics.median(x),"p90",sorted(x)[int(len(x)*.9)],"max",max(x), ">10ms", sum(v>10 for v in x), "| minq median", statistics.median(m))
