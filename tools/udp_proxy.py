"""Deterministic loopback-only impairment fixture for encrypted UDP traffic."""
import heapq, random, select, socket, threading, time

class LossyProxy:
    def __init__(self, target, loss=0.0, jitter_ms=0.0, seed=17):
        if not 0 <= loss <= .5 or not 0 <= jitter_ms <= 100:
            raise ValueError('fixture impairment outside bounded range')
        if target[0] != '127.0.0.1':
            raise ValueError('test proxy is loopback-only')
        self.target=target; self.loss=loss; self.jitter=jitter_ms/1000
        self.rng=random.Random(seed); self.client=None; self.pending=[]; self.counter=0
        self.sock=socket.socket(socket.AF_INET,socket.SOCK_DGRAM); self.sock.bind(('127.0.0.1',0))
        self.sock.setblocking(False); self.address=self.sock.getsockname()
        self.done=threading.Event(); self.thread=threading.Thread(target=self._run,daemon=True)
        self.sent=0; self.dropped=0
    def __enter__(self):
        self.thread.start();return self
    def __exit__(self,*args):
        self.done.set();self.thread.join(1);self.sock.close()
    def _run(self):
        while not self.done.is_set():
            readable,_,_=select.select([self.sock],[],[],.002)
            if readable:
                try: data,peer=self.sock.recvfrom(65535)
                except BlockingIOError:continue
                if peer==self.target:
                    destination=self.client
                else:
                    self.client=peer;destination=self.target
                if destination is None:continue
                if self.rng.random()<self.loss:
                    self.dropped+=1;continue
                self.counter+=1
                if len(self.pending)<4096:
                    heapq.heappush(self.pending,(time.monotonic()+self.rng.random()*self.jitter,self.counter,destination,data))
                else:self.dropped+=1
            now=time.monotonic()
            while self.pending and self.pending[0][0]<=now:
                _,_,destination,data=heapq.heappop(self.pending)
                try:self.sock.sendto(data,destination);self.sent+=1
                except (BlockingIOError,OSError):self.dropped+=1
