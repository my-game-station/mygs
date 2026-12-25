import sys,wave,numpy as np
p=sys.argv[1]; F=15000; sr=48000
if p.endswith('.wav'):
    w=wave.open(p); d=np.frombuffer(w.readframes(w.getnframes()),dtype=np.int16).reshape(-1,w.getnchannels())
else: d=np.fromfile(p,dtype=np.int16).reshape(-1,2)
res={}
for ch in (0,1):
    x=d[:,ch].astype(np.float64)
    n=np.arange(len(x)); z=x*np.exp(-2j*np.pi*F*n/sr)
    B=48  # 1ms blocks
    m=len(z)//B; zb=z[:m*B].reshape(m,B).mean(1)
    amp=np.abs(zb)*2; ph=np.angle(zb)
    on=amp>0.5*np.median(amp[amp>np.percentile(amp,50)]) if (amp>100).any() else amp>1e9
    idx=np.flatnonzero(amp>1000)
    if len(idx)==0: print("ch",ch,"no pilot"); continue
    a,b=idx[0]+20,idx[-1]-20
    A=amp[a:b]; P=np.unwrap(ph[a:b]); dp=np.diff(P)
    med=np.median(A)
    # remove slow drift (freq offset): subtract running median of dp
    k=101; pad=np.pad(dp,k//2,mode='edge'); 
    from numpy.lib.stride_tricks import sliding_window_view
    rm=np.median(sliding_window_view(pad,k),axis=1)
    jump=np.abs(dp-rm)
    dips=np.flatnonzero(A<0.6*med); jumps=np.flatnonzero(jump>0.6)
    def cl(v):
        out=[];last=-99
        for i in v:
            if i-last>3: out.append(i)
            last=i
        return out
    dips,jumps=cl(dips),cl(jumps)
    dur=(b-a)/1000
    print(f"ch{ch}: pilot {dur:.1f}s amp med {med:.0f}  dips {len(dips)}  phase-jumps {len(jumps)}  per-min dips {len(dips)/dur*60:.1f} jumps {len(jumps)/dur*60:.1f} mean-freq-offset {np.median(rm)/(2*np.pi)*1000:.2f}Hz")
    if ch==0:
        print("  dips at", [f"{(a+i)/1000:.3f}" for i in dips[:20]])
        print("  jumps at", [f"{(a+i)/1000:.3f}" for i in jumps[:20]])
