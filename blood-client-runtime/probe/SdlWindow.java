import org.lwjgl.BufferUtils;
import org.lwjgl.opengl.GL;
import org.lwjgl.opengl.GL11;
import org.lwjgl.sdl.SDLError;
import org.lwjgl.sdl.SDLInit;
import org.lwjgl.sdl.SDLVideo;
import org.lwjgl.system.MemoryStack;
import java.nio.ByteBuffer;

/** GlWindow.java for clients that ship SDL instead of GLFW: real window, clear, read a pixel back. */
public class SdlWindow {
    public static void main(String[] args) {
        if (!SDLInit.SDL_Init(SDLInit.SDL_INIT_VIDEO)) throw new RuntimeException("R:init failed " + SDLError.SDL_GetError());
        SDLVideo.SDL_GL_SetAttribute(SDLVideo.SDL_GL_CONTEXT_MAJOR_VERSION, 3);
        SDLVideo.SDL_GL_SetAttribute(SDLVideo.SDL_GL_CONTEXT_MINOR_VERSION, 2);
        SDLVideo.SDL_GL_SetAttribute(SDLVideo.SDL_GL_CONTEXT_PROFILE_MASK, SDLVideo.SDL_GL_CONTEXT_PROFILE_CORE);
        long w = SDLVideo.SDL_CreateWindow("blood", 320, 240, SDLVideo.SDL_WINDOW_OPENGL);
        if (w == 0L) throw new RuntimeException("R:no window " + SDLError.SDL_GetError());
        long context = SDLVideo.SDL_GL_CreateContext(w);
        if (context == 0L) throw new RuntimeException("R:no context " + SDLError.SDL_GetError());
        SDLVideo.SDL_GL_MakeCurrent(w, context);
        GL.createCapabilities();
        StringBuilder r = new StringBuilder("R:");
        try (MemoryStack s = MemoryStack.stackPush()) {
            java.nio.IntBuffer x = s.mallocInt(1), y = s.mallocInt(1);
            SDLVideo.SDL_GetWindowSizeInPixels(w, x, y);
            r.append(x.get(0)).append('x').append(y.get(0));
        }
        GL11.glClearColor(0.25f, 0.5f, 0.75f, 1.0f);
        ByteBuffer px = BufferUtils.createByteBuffer(4);
        for (int i = 0; i < 3; i++) {
            GL11.glClear(GL11.GL_COLOR_BUFFER_BIT);
            GL11.glReadPixels(10, 10, 1, 1, GL11.GL_RGBA, GL11.GL_UNSIGNED_BYTE, px);
            SDLVideo.SDL_GL_SwapWindow(w);
        }
        for (int i = 0; i < 4; i++) r.append(' ').append(px.get(i) & 255);
        r.append(" err=").append(GL11.glGetError()).append(' ').append(GL11.glGetString(GL11.GL_RENDERER));
        SDLVideo.SDL_GL_DestroyContext(context);
        SDLVideo.SDL_DestroyWindow(w);
        SDLInit.SDL_Quit();
        System.out.println(r);
        throw new RuntimeException(r.toString());
    }
}
