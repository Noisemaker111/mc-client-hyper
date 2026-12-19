package probe;

// Two separately packaged callers. Only the JDK runs main.
public final class Dispatch {
    public static class Common {
        public void onInitialize() { Provider.trace = Provider.safe(7); }
    }

    public void onInitializeClient() { update(0); }

    public int update(int divisor) {
        try {
            return Provider.write(divisor);
        } catch (ArithmeticException expected) {
            Provider.trace += 13;
            return -Provider.trace;
        }
    }

    public static int snapshot() { return Provider.trace; }

    public static void main(String[] args) {
        new Common().onInitialize();
        Dispatch receiver = new Dispatch();
        receiver.onInitializeClient();
        System.out.println(snapshot());
        for (int x : new int[] {7, 0, -1, 0, Integer.MIN_VALUE}) {
            System.out.println(receiver.update(x) + " " + snapshot());
            try {
                int result = Provider.write(x);
                System.out.println(result + " " + snapshot());
            } catch (ArithmeticException e) {
                System.out.println(e.getClass().getName().replace('.', '/') + " " + snapshot());
            }
        }
    }
}

class Provider {
    static int trace = 5;
    static int safe(int x) { return x * 3 + 1; }
    static int divide(int divisor) { return Integer.MIN_VALUE / divisor; }
    static int write(int x) {
        trace = 31 * trace + 11;
        int value = divide(x);
        trace += 17;
        return value;
    }
}
