import org.lwjgl.glfw.GLFW;
import org.lwjgl.glfw.GLFWErrorCallback;
import org.lwjgl.opengl.GL;
import org.lwjgl.opengl.GL11;
import org.lwjgl.system.MemoryStack;
import java.nio.ByteBuffer;
import org.lwjgl.BufferUtils;

/** Opens a real window with the client's own LWJGL, clears it and reads a pixel back. It ends by throwing its result line, so HotSpot and Blood runs compare. */
public class GlWindow {
    public static void main(String[] args) {
        GLFWErrorCallback.createPrint(System.err).set();
        if (!GLFW.glfwInit()) throw new RuntimeException("R:init failed");
        GLFW.glfwDefaultWindowHints();
        GLFW.glfwWindowHint(GLFW.GLFW_CONTEXT_VERSION_MAJOR, 3);
        GLFW.glfwWindowHint(GLFW.GLFW_CONTEXT_VERSION_MINOR, 2);
        GLFW.glfwWindowHint(GLFW.GLFW_OPENGL_PROFILE, GLFW.GLFW_OPENGL_CORE_PROFILE);
        long w = GLFW.glfwCreateWindow(320, 240, "blood", 0L, 0L);
        if (w == 0L) throw new RuntimeException("R:no window");
        GLFW.glfwMakeContextCurrent(w);
        GL.createCapabilities();
        StringBuilder r = new StringBuilder("R:");
        try (MemoryStack s = MemoryStack.stackPush()) {
            java.nio.IntBuffer x = s.mallocInt(1), y = s.mallocInt(1);
            GLFW.glfwGetFramebufferSize(w, x, y);
            r.append(x.get(0)).append('x').append(y.get(0));
        }
        GL11.glClearColor(0.25f, 0.5f, 0.75f, 1.0f);
        ByteBuffer px = BufferUtils.createByteBuffer(4);
        for (int i = 0; i < 3; i++) {
            GL11.glClear(GL11.GL_COLOR_BUFFER_BIT);
            GL11.glReadPixels(10, 10, 1, 1, GL11.GL_RGBA, GL11.GL_UNSIGNED_BYTE, px);
            GLFW.glfwSwapBuffers(w);
            GLFW.glfwPollEvents();
        }
        // A callback that itself calls natives, as a click handler does: it must run once and return into the call that raised it.
        int[] calls = {0};
        GLFW.glfwSetErrorCallback((code, text) -> calls[0] += GLFW.glfwGetVersionString().isEmpty() ? 100 : 1).free();
        GLFW.glfwWindowHint(0x7fffffff, 1);
        GLFW.glfwWindowHint(0x7fffffff, 1);
        r.append(" cb=").append(calls[0]);
        for (int i = 0; i < 4; i++) r.append(' ').append(px.get(i) & 255);
        r.append(" err=").append(GL11.glGetError()).append(' ').append(GL11.glGetString(GL11.GL_RENDERER));
        GLFW.glfwDestroyWindow(w);
        GLFW.glfwTerminate();
        System.out.println(r);
        throw new RuntimeException(r.toString());
    }
}
