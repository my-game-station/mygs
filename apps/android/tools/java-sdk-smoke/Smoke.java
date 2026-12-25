import android.view.Surface;
import app.mygs.receiver.MygsReceiverSession;
import app.mygs.receiver.MygsFeatureClient;
import app.mygs.receiver.FeatureResponse;
import app.mygs.receiver.ReceiverTelemetry;
import app.mygs.receiver.Native;
import java.util.concurrent.Executor;

/** Compile against classes.jar from the produced AAR, never diagnostic app classes. */
final class Smoke {
    static byte[] use(String address, byte[] certificate, String credential,
                      String request, Surface surface, Executor callbacks) throws Exception {
        MygsReceiverSession.Listener listener = new MygsReceiverSession.Listener() {
            public void onControl(long generation, String json) {}
            public void onFeedback(long generation, String json) {}
            public void onError(long generation, String message) {}
        };
        try (MygsReceiverSession session = new MygsReceiverSession(address, certificate, credential, listener, callbacks)) {
            session.setSurface(surface);
            session.setMuted(true);
            session.setInputEnabled(false);
            session.command("{\"type\":\"list\"}");
            session.clearFeedback();
            session.setListener(listener, callbacks);
            long generation = session.getGeneration();
            String attachment = session.getSessionId();
            ReceiverTelemetry data = session.telemetry();
            long frames = data.getRenderedFrames() + data.getDroppedFrames();
            Long bitrate = data.getBitrateBitsPerSecond();
            Long latency = data.getTransportLatencyMs();
            long counters = data.getQueuedBytes() + data.getAudioUnderflows() + data.getDecoderResets()
                          + data.getDecoderInputUnavailable() + data.getGatedVideoFrames();
            FeatureResponse response = session.feature(request);
            int status = response.getStatus();
            String type = response.getContentType(), etag = response.getEtag();
            session.setSurface(null);
            return response.getBody();
        }
    }
    static byte[] standalone(String address, byte[] certificate, String credential, String request) {
        try (MygsFeatureClient features = new MygsFeatureClient(address, certificate, credential)) {
            return features.feature(request).getBody();
        }
    }
    static byte[] preservedNative(String address, byte[] certificate, String credential, String request) {
        return Native.feature(address, certificate, credential, request);
    }
}
