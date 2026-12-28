import android.content.ClipData;
import android.graphics.Bitmap;
import android.graphics.PixelFormat;
import android.graphics.Rect;
import android.hardware.display.VirtualDisplay;
import android.media.Image;
import android.media.ImageReader;
import android.os.Handler;
import android.os.HandlerThread;
import android.os.IBinder;
import android.os.SystemClock;
import android.util.Base64;
import android.view.InputDevice;
import android.view.InputEvent;
import android.view.KeyCharacterMap;
import android.view.KeyEvent;
import android.view.MotionEvent;
import android.view.Surface;
import java.io.BufferedReader;
import java.io.ByteArrayOutputStream;
import java.io.FileDescriptor;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStreamReader;
import java.io.OutputStream;
import java.io.PrintStream;
import java.lang.reflect.InvocationTargetException;
import java.lang.reflect.Method;
import java.nio.ByteBuffer;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.List;

/**
 * otd's server on an Android device: sends its screen as JPEG frames and injects input (docs/devices.md).
 *
 * <p>otd runs it as the shell user with {@code app_process}; it ends with the connection. What it reads
 * and writes is described in {@code crates/devices/src/wire.rs}. After a change run {@code cargo xtask
 * device-server}, which compiles it into the committed {@code device-server.dex}.
 */
public final class DeviceServer {
    /** How often the screen is checked for a rotation or a fold, which change its size. */
    private static final long SCREEN_CHECK_MS = 200;

    private static final int KEYCODE_PASTE = 279;

    private static OutputStream out;
    private static Handler frames;

    // Only touched on the frames thread. Static, or they are garbage collected and the frames stop.
    private static boolean shown;
    private static int maxWidth;
    private static int maxHeight;
    private static int quality;
    private static Screen screen;
    private static ImageReader reader;
    private static Mirror mirror;
    private static Bitmap bitmap;

    // Only touched on the main thread.
    private static long touchDownTime;

    public static void main(String[] args) {
        // Frames go to the real stdout. Anything the framework prints must not end up among them.
        out = new FileOutputStream(FileDescriptor.out);
        System.setOut(new PrintStream(new FileOutputStream(FileDescriptor.err), true));
        try {
            HandlerThread thread = new HandlerThread("frames");
            thread.start();
            frames = new Handler(thread.getLooper());
            Screen.current();
            send('R', "1".getBytes(StandardCharsets.UTF_8));
            BufferedReader in =
                    new BufferedReader(new InputStreamReader(System.in, StandardCharsets.UTF_8));
            for (String line = in.readLine(); line != null; line = in.readLine()) {
                answer(line);
            }
        } catch (Throwable error) {
            fail(error);
        }
        System.exit(0);
    }

    /** Run one line, {@code <number> <command> <arguments>}, and say how it went. */
    private static void answer(String line) throws IOException {
        String[] words = line.split(" ");
        String reply = words[0];
        try {
            run(words);
        } catch (Throwable error) {
            reply += " " + describe(error);
        }
        send('A', reply.getBytes(StandardCharsets.UTF_8));
    }

    private static void run(String[] words) throws Exception {
        switch (words[1]) {
            case "show":
                int width = Integer.parseInt(words[2]);
                int height = Integer.parseInt(words[3]);
                int jpegQuality = Integer.parseInt(words[4]);
                frames.post(() -> show(width, height, jpegQuality));
                break;
            case "hide":
                frames.post(DeviceServer::hide);
                break;
            case "touch":
                touch(words[2], Float.parseFloat(words[3]), Float.parseFloat(words[4]));
                break;
            case "scroll":
                scroll(
                        Float.parseFloat(words[2]),
                        Float.parseFloat(words[3]),
                        Float.parseFloat(words[4]),
                        Float.parseFloat(words[5]));
                break;
            case "key":
                key(Integer.parseInt(words[2]), Integer.parseInt(words[3]));
                break;
            case "turn":
                turn(words[2]);
                break;
            case "text":
                text(new String(Base64.decode(words[2], Base64.DEFAULT), StandardCharsets.UTF_8));
                break;
            default:
                throw new IllegalArgumentException("unknown command " + words[1]);
        }
    }

    // Frames

    private static final Runnable CHECK_SCREEN =
            new Runnable() {
                @Override
                public void run() {
                    try {
                        if (!Screen.current().sameAs(screen)) {
                            start();
                        }
                    } catch (Throwable error) {
                        fail(error);
                    }
                    frames.postDelayed(this, SCREEN_CHECK_MS);
                }
            };

    private static void show(int width, int height, int jpegQuality) {
        if (shown && width == maxWidth && height == maxHeight && jpegQuality == quality) {
            return;
        }
        maxWidth = width;
        maxHeight = height;
        quality = jpegQuality;
        try {
            start();
        } catch (Throwable error) {
            fail(error);
        }
        if (!shown) {
            shown = true;
            frames.postDelayed(CHECK_SCREEN, SCREEN_CHECK_MS);
        }
    }

    private static void hide() {
        shown = false;
        frames.removeCallbacks(CHECK_SCREEN);
        stop();
    }

    /** Mirror the screen as it is now into a reader that fits the size asked for. */
    private static void start() throws Exception {
        stop();
        screen = Screen.current();
        float scale =
                Math.min(
                        1f,
                        Math.min(
                                (float) maxWidth / screen.width, (float) maxHeight / screen.height));
        int width = Math.max(1, Math.round(screen.width * scale));
        int height = Math.max(1, Math.round(screen.height * scale));
        reader = ImageReader.newInstance(width, height, PixelFormat.RGBA_8888, 3);
        reader.setOnImageAvailableListener(DeviceServer::sendFrame, frames);
        mirror = Mirror.open(reader.getSurface(), screen, width, height);
    }

    private static void stop() {
        if (mirror != null) {
            mirror.close();
            mirror = null;
        }
        if (reader != null) {
            reader.close();
            reader = null;
        }
    }

    private static void sendFrame(ImageReader from) {
        if (from != reader) {
            return;
        }
        try (Image image = from.acquireLatestImage()) {
            if (image == null) {
                return;
            }
            Image.Plane plane = image.getPlanes()[0];
            int stride = plane.getRowStride() / plane.getPixelStride();
            int width = image.getWidth();
            int height = image.getHeight();
            if (bitmap == null || bitmap.getWidth() != stride || bitmap.getHeight() != height) {
                bitmap = Bitmap.createBitmap(stride, height, Bitmap.Config.ARGB_8888);
            }
            bitmap.copyPixelsFromBuffer(plane.getBuffer());
            Bitmap picture =
                    stride == width ? bitmap : Bitmap.createBitmap(bitmap, 0, 0, width, height);
            ByteArrayOutputStream body = new ByteArrayOutputStream(128 * 1024);
            body.write(ByteBuffer.allocate(8).putInt(width).putInt(height).array());
            picture.compress(Bitmap.CompressFormat.JPEG, quality, body);
            send('F', body.toByteArray());
        } catch (Throwable error) {
            fail(error);
        }
    }

    /** The default display's size as it is turned now. */
    private static final class Screen {
        final int width;
        final int height;
        final int rotation;
        final int layerStack;
        final int dpi;

        private Screen(Object info) throws Exception {
            width = info.getClass().getField("logicalWidth").getInt(info);
            height = info.getClass().getField("logicalHeight").getInt(info);
            rotation = info.getClass().getField("rotation").getInt(info);
            layerStack = info.getClass().getField("layerStack").getInt(info);
            dpi = info.getClass().getField("logicalDensityDpi").getInt(info);
        }

        static Screen current() throws Exception {
            Class<?> type = Class.forName("android.hardware.display.DisplayManagerGlobal");
            Object displays = type.getMethod("getInstance").invoke(null);
            Object info = type.getMethod("getDisplayInfo", int.class).invoke(displays, 0);
            if (info == null) {
                throw new IllegalStateException("the device has no display");
            }
            return new Screen(info);
        }

        boolean sameAs(Screen other) {
            return width == other.width && height == other.height && rotation == other.rotation;
        }
    }

    /** A second display that shows what the default one does. */
    private interface Mirror {
        void close();

        static Mirror open(Surface surface, Screen screen, int width, int height)
                throws Exception {
            Method create;
            try {
                create =
                        Class.forName("android.hardware.display.DisplayManager")
                                .getMethod(
                                        "createVirtualDisplay",
                                        String.class,
                                        int.class,
                                        int.class,
                                        int.class,
                                        Surface.class);
            } catch (NoSuchMethodException older) {
                return openOlder(surface, screen, width, height);
            }
            VirtualDisplay display =
                    (VirtualDisplay)
                            create.invoke(null, "OpenThrottle", width, height, 0, surface);
            return display::release;
        }

        /** Before Android had that method, the shell user could make a display itself. */
        static Mirror openOlder(Surface surface, Screen screen, int width, int height)
                throws Exception {
            Class<?> control = Class.forName("android.view.SurfaceControl");
            IBinder display =
                    (IBinder)
                            control.getMethod("createDisplay", String.class, boolean.class)
                                    .invoke(null, "OpenThrottle", false);
            control.getMethod("openTransaction").invoke(null);
            try {
                control.getMethod("setDisplaySurface", IBinder.class, Surface.class)
                        .invoke(null, display, surface);
                control.getMethod(
                                "setDisplayProjection",
                                IBinder.class,
                                int.class,
                                Rect.class,
                                Rect.class)
                        .invoke(
                                null,
                                display,
                                0,
                                new Rect(0, 0, screen.width, screen.height),
                                new Rect(0, 0, width, height));
                control.getMethod("setDisplayLayerStack", IBinder.class, int.class)
                        .invoke(null, display, screen.layerStack);
            } finally {
                control.getMethod("closeTransaction").invoke(null);
            }
            return () -> {
                try {
                    control.getMethod("destroyDisplay", IBinder.class).invoke(null, display);
                } catch (ReflectiveOperationException error) {
                    System.err.println("destroyDisplay: " + describe(error));
                }
            };
        }
    }

    // Input. Positions are fractions of the screen as it is turned now.

    private static void touch(String phase, float x, float y) throws Exception {
        long now = SystemClock.uptimeMillis();
        int action;
        switch (phase) {
            case "down":
                touchDownTime = now;
                action = MotionEvent.ACTION_DOWN;
                break;
            case "move":
                action = MotionEvent.ACTION_MOVE;
                break;
            case "up":
                action = MotionEvent.ACTION_UP;
                break;
            default:
                throw new IllegalArgumentException("unknown touch " + phase);
        }
        MotionEvent.PointerCoords coords = at(Screen.current(), x, y);
        coords.pressure = action == MotionEvent.ACTION_UP ? 0f : 1f;
        coords.size = 1f;
        inject(
                motion(
                        touchDownTime,
                        now,
                        action,
                        MotionEvent.TOOL_TYPE_FINGER,
                        coords,
                        InputDevice.SOURCE_TOUCHSCREEN));
    }

    /** Turn the wheel so that the content moves by these fractions of the screen. */
    private static void scroll(float x, float y, float dx, float dy) throws Exception {
        Screen now = Screen.current();
        MotionEvent.PointerCoords coords = at(now, x, y);
        // A view moves by 64 dp for each step of the wheel.
        float step = 64f * now.dpi / 160f;
        coords.setAxisValue(MotionEvent.AXIS_HSCROLL, -dx * now.width / step);
        coords.setAxisValue(MotionEvent.AXIS_VSCROLL, dy * now.height / step);
        long time = SystemClock.uptimeMillis();
        inject(
                motion(
                        time,
                        time,
                        MotionEvent.ACTION_SCROLL,
                        MotionEvent.TOOL_TYPE_MOUSE,
                        coords,
                        InputDevice.SOURCE_MOUSE));
    }

    private static MotionEvent.PointerCoords at(Screen screen, float x, float y) {
        MotionEvent.PointerCoords coords = new MotionEvent.PointerCoords();
        coords.x = Math.min(x * screen.width, screen.width - 1);
        coords.y = Math.min(y * screen.height, screen.height - 1);
        return coords;
    }

    private static MotionEvent motion(
            long downTime,
            long time,
            int action,
            int tool,
            MotionEvent.PointerCoords coords,
            int source) {
        MotionEvent.PointerProperties pointer = new MotionEvent.PointerProperties();
        pointer.id = 0;
        pointer.toolType = tool;
        return MotionEvent.obtain(
                downTime,
                time,
                action,
                1,
                new MotionEvent.PointerProperties[] {pointer},
                new MotionEvent.PointerCoords[] {coords},
                0,
                0,
                1f,
                1f,
                0,
                0,
                source,
                0);
    }

    private static void key(int code, int meta) throws Exception {
        long now = SystemClock.uptimeMillis();
        for (int action : new int[] {KeyEvent.ACTION_DOWN, KeyEvent.ACTION_UP}) {
            inject(
                    new KeyEvent(
                            now,
                            SystemClock.uptimeMillis(),
                            action,
                            code,
                            0,
                            meta,
                            KeyCharacterMap.VIRTUAL_KEYBOARD,
                            0,
                            0,
                            InputDevice.SOURCE_KEYBOARD));
        }
    }

    private static void text(String text) throws Exception {
        KeyCharacterMap keys = KeyCharacterMap.load(KeyCharacterMap.VIRTUAL_KEYBOARD);
        KeyEvent[] events = keys.getEvents(text.toCharArray());
        if (events != null) {
            for (KeyEvent event : events) {
                inject(event);
            }
            return;
        }
        // Some character has no key: paste the text instead.
        setClipboard(text);
        key(KEYCODE_PASTE, 0);
    }

    /**
     * Turn the screen a quarter. Auto-rotate is switched off for it, or the sensor turns the screen
     * back.
     */
    private static void turn(String way) throws Exception {
        // An app that does not turn leaves the screen as it is, so go on from what was set last.
        int from =
                setting("get", "accelerometer_rotation").equals("0")
                        ? Integer.parseInt(setting("get", "user_rotation"))
                        : Screen.current().rotation;
        // ROTATION_90 is a device held a quarter to the left.
        int to = (from + (way.equals("left") ? 1 : 3)) % 4;
        setting("put", "accelerometer_rotation", "0");
        setting("put", "user_rotation", Integer.toString(to));
    }

    /** Run {@code settings <verb> system <name> <value>}. */
    private static String setting(String verb, String... words) throws Exception {
        List<String> command = new ArrayList<>(Arrays.asList("settings", verb, "system"));
        command.addAll(Arrays.asList(words));
        Process process = new ProcessBuilder(command).redirectErrorStream(true).start();
        BufferedReader said =
                new BufferedReader(
                        new InputStreamReader(process.getInputStream(), StandardCharsets.UTF_8));
        String first = said.readLine();
        if (process.waitFor() != 0) {
            throw new IllegalStateException("settings " + verb + ": " + first);
        }
        return first == null ? "" : first.trim();
    }

    private static void setClipboard(String text) throws Exception {
        IBinder binder =
                (IBinder)
                        Class.forName("android.os.ServiceManager")
                                .getMethod("getService", String.class)
                                .invoke(null, "clipboard");
        Object clipboard =
                Class.forName("android.content.IClipboard$Stub")
                        .getMethod("asInterface", IBinder.class)
                        .invoke(null, binder);
        for (Method method : clipboard.getClass().getMethods()) {
            if (!method.getName().equals("setPrimaryClip")) {
                continue;
            }
            // Newer versions add an attribution tag, a user and a device to the clip and the package.
            Class<?>[] types = method.getParameterTypes();
            Object[] values = new Object[types.length];
            boolean named = false;
            for (int i = 0; i < types.length; i++) {
                if (types[i] == ClipData.class) {
                    values[i] = ClipData.newPlainText(null, text);
                } else if (types[i] == String.class && !named) {
                    values[i] = "com.android.shell";
                    named = true;
                } else if (types[i] == int.class) {
                    values[i] = 0;
                }
            }
            method.invoke(clipboard, values);
            return;
        }
        throw new NoSuchMethodException("IClipboard.setPrimaryClip");
    }

    private static void inject(InputEvent event) throws Exception {
        Class<?> type;
        try {
            type = Class.forName("android.hardware.input.InputManagerGlobal");
        } catch (ClassNotFoundException older) {
            type = Class.forName("android.hardware.input.InputManager");
        }
        Object input = type.getMethod("getInstance").invoke(null);
        // 0: do not wait for the app to handle it.
        Object taken =
                type.getMethod("injectInputEvent", InputEvent.class, int.class)
                        .invoke(input, event, 0);
        if (!Boolean.TRUE.equals(taken)) {
            throw new IllegalStateException("Android refused the input");
        }
    }

    // Messages to otd

    private static void send(char kind, byte[] body) throws IOException {
        ByteBuffer message = ByteBuffer.allocate(5 + body.length);
        message.putInt(1 + body.length).put((byte) kind).put(body);
        synchronized (DeviceServer.class) {
            out.write(message.array());
        }
    }

    /** Tell otd why the server cannot go on, and end it. */
    private static void fail(Throwable error) {
        error.printStackTrace();
        try {
            send('X', describe(error).getBytes(StandardCharsets.UTF_8));
        } catch (IOException gone) {
            // otd has closed the connection.
        }
        System.exit(1);
    }

    private static String describe(Throwable error) {
        while (error instanceof InvocationTargetException && error.getCause() != null) {
            error = error.getCause();
        }
        return error.toString().replace('\n', ' ');
    }
}
