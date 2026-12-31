package vynx.agent;

import java.lang.instrument.Instrumentation;

public final class VynxAgent {
    public static void premain(String agentArgs, Instrumentation inst) {
        try {
            inst.addTransformer(new TitleScreenTransformer(), false);
            System.out.println("[VYNX-INGAME] Vynx Client In-Game UI Agent loaded.");
        } catch (Throwable t) {
            System.err.println("[VYNX-INGAME] Failed to initialize agent: " + t);
        }
    }
}
