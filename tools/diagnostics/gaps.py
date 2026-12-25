import sys, wave, numpy as np
p=sys.argv[1]
d=np.fromfile(p,dtype=np.int16).reshape(-1,2).astype(np.float32); sr=48000
x=d[:,0]; m=np.abs(d).max(1)
nz=np.flatnonzero(m>50); a,b=nz[0],nz[-1]
# discontinuity: second difference spike vs local level
dd=np.abs(np.diff(x[a:b],2)); loc=np.convolve(dd,np.ones(960)/960,'same')+30
j=np.flatnonzero(dd>15*loc); cl=[];last=-10**9
for k in j:
    if k-last>480: cl.append(k)
    last=k
# short zero runs (>=0.5ms) inside sound
z=(m[a:b]<=1).astype(np.int8); idx=np.flatnonzero(np.diff(np.concatenate(([0],z,[0]))))
runs=[(s,e-s) for s,e in zip(idx[::2],idx[1::2]) if e-s>=24]
env=np.convolve(m[a:b],np.ones(480)/480,'same')
holes=[(s,L) for s,L in runs if env[max(0,s-480)]>200 and env[min(len(env)-1,s+L+480)]>200]
dur=(b-a)/sr
print(f"{p.split('/')[-1]}: {dur:.0f}s  discontinuities {len(cl)} ({len(cl)/dur*60:.0f}/min)  silent holes {len(holes)} total {sum(L for _,L in holes)/48:.0f}ms")
print("  holes:", [f"{(a+s)/sr:.2f}s/{L/48:.1f}ms" for s,L in holes[:12]])
