"""PTS-preserving offline analysis of common-clock MyGS recordings, including loss.

GStreamer decodes timestamped AnnexB AUs; output PTS is read from each decoded
buffer. Never assume decoded frame index equals an input access-unit index.
"""
import array,json,math,threading,time
from pathlib import Path

def rows(path,payload_length):
    result=[]
    for line in Path(path).read_text().splitlines():
        value=json.loads(line);offset=value['offset'];length=value['length'];pts=value['pts_ns']
        assert isinstance(offset,int)and isinstance(length,int)and 0<=offset and 0<length<=4*1024*1024 and offset+length<=payload_length,'invalid recorded payload bounds'
        assert isinstance(pts,int)and 0<=pts<=((1<<63)-1),'common recording lacks valid PTS'
        result.append(value)
    return result

def video_samples(recording,metadata):
    import gi
    gi.require_version('Gst','1.0')
    from gi.repository import Gst
    Gst.init(None)
    data=(recording/'video.ts').read_bytes();timing=rows(recording/metadata['video_timing'],len(data))
    codec=metadata['video_codec'];assert codec in['h264','hevc'],'marker decoder supports H264/HEVC'
    media='h264'if codec=='h264'else'h265'
    pipeline=Gst.parse_launch(f'appsrc name=source format=time is-live=false block=true caps="video/x-{media},stream-format=byte-stream,alignment=au" ! {media}parse ! avdec_{media} ! videoconvert ! videoscale ! video/x-raw,format=GRAY8,width=32,height=18 ! appsink name=output sync=false max-buffers=8 drop=false')
    source=pipeline.get_by_name('source');sink=pipeline.get_by_name('output');errors=[]
    def feed():
        try:
            for value in timing:
                payload=data[value['offset']:value['offset']+value['length']]
                buffer=Gst.Buffer.new_allocate(None,len(payload),None);buffer.fill(0,payload);buffer.pts=value['pts_ns'];buffer.dts=Gst.CLOCK_TIME_NONE
                assert source.emit('push-buffer',buffer)==Gst.FlowReturn.OK,'timestamped decoder rejected input'
            source.emit('end-of-stream')
        except Exception as error:errors.append(error);source.emit('end-of-stream')
    pipeline.set_state(Gst.State.PLAYING);thread=threading.Thread(target=feed,daemon=True);thread.start()
    output=[];deadline=time.monotonic()+20
    try:
        while time.monotonic()<deadline:
            sample=sink.emit('try-pull-sample',100_000_000)
            if sample:
                buffer=sample.get_buffer();assert buffer.pts!=Gst.CLOCK_TIME_NONE,'decoder discarded source PTS'
                pixels=buffer.extract_dup(0,buffer.get_size());assert len(pixels)==576,('unexpected grayscale stride',len(pixels))
                output.append((buffer.pts/1e9,sum(pixels)/576))
            elif sink.get_property('eos'):break
            message=pipeline.get_bus().pop_filtered(Gst.MessageType.ERROR)
            if message:raise RuntimeError(str(message.parse_error()))
        else:raise TimeoutError('timed video decoder exceeded bounded deadline')
        if errors:raise errors[0]
        assert output,'no decoded timed video'
        return sorted(output)
    finally:
        pipeline.set_state(Gst.State.NULL);thread.join(2)

def audio_samples(recording,metadata):
    data=(recording/'audio.pcm').read_bytes();timing=rows(recording/metadata['audio_timing'],len(data));result=[]
    for value in timing:
        payload=data[value['offset']:value['offset']+value['length']];assert len(payload)%4==0,'incomplete stereo PCM'
        for offset in range(0,len(payload),960):
            samples=array.array('h');samples.frombytes(payload[offset:offset+960])
            if __import__('sys').byteorder!='little':samples.byteswap()
            rms=math.sqrt(sum(int(s)*int(s)for s in samples)/len(samples))
            result.append((value['pts_ns']/1e9+offset/192000,rms))
    assert result,'no timed PCM';return result
