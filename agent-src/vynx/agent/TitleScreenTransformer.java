package vynx.agent;

import java.lang.instrument.ClassFileTransformer;
import java.nio.charset.StandardCharsets;
import java.security.ProtectionDomain;

import vynx.internal.asm.ClassReader;
import vynx.internal.asm.ClassVisitor;
import vynx.internal.asm.ClassWriter;
import vynx.internal.asm.Label;
import vynx.internal.asm.MethodVisitor;
import vynx.internal.asm.Opcodes;

public final class TitleScreenTransformer implements ClassFileTransformer {
    private static final byte[] MARKER_TITLE = "narrator.screen.title".getBytes(StandardCharsets.UTF_8);
    private static final byte[] MARKER_SP = "menu.singleplayer".getBytes(StandardCharsets.UTF_8);

    private static final byte[] MARKER_MP_TITLE = "multiplayer.title".getBytes(StandardCharsets.UTF_8);
    private static final byte[] MARKER_MP_SELECT = "selectServer.select".getBytes(StandardCharsets.UTF_8);
    private static final byte[] MARKER_MP_ADD = "selectServer.add".getBytes(StandardCharsets.UTF_8);

    // Cached Screen superclass method signatures discovered from TitleScreen (used to instrument JoinMultiplayerScreen)
    private static volatile String cachedScreenSuper = null;
    private static volatile String cachedRenderMethod = null;
    private static volatile String cachedRenderDesc = null;
    private static volatile boolean cachedRenderSingleArg = false;
    private static volatile String cachedMouseMethod = null;
    private static volatile String cachedMouseDesc = null;

    private static boolean containsBytes(byte[] haystack, byte[] needle) {
        if (haystack == null || needle == null || haystack.length < needle.length) {
            return false;
        }
        outer:
        for (int i = 0; i <= haystack.length - needle.length; i++) {
            for (int j = 0; j < needle.length; j++) {
                if (haystack[i + j] != needle[j]) {
                    continue outer;
                }
            }
            return true;
        }
        return false;
    }

    @Override
    public byte[] transform(
            ClassLoader loader,
            String className,
            Class<?> classBeingRedefined,
            ProtectionDomain protectionDomain,
            byte[] classfileBuffer) {
        if (classfileBuffer == null) {
            return null;
        }
        if (className != null && (className.startsWith("java/") || className.startsWith("javax/")
                || className.startsWith("sun/") || className.startsWith("jdk/")
                || className.startsWith("vynx/"))) {
            return null;
        }

        boolean isTitleScreen = containsBytes(classfileBuffer, MARKER_TITLE)
                && containsBytes(classfileBuffer, MARKER_SP);
        if (isTitleScreen) {
            return transformTitleScreen(loader, className, classfileBuffer);
        }

        boolean isMultiplayerScreen = containsBytes(classfileBuffer, MARKER_MP_TITLE)
                && containsBytes(classfileBuffer, MARKER_MP_SELECT)
                && containsBytes(classfileBuffer, MARKER_MP_ADD);
        if (isMultiplayerScreen) {
            return transformMultiplayerScreen(loader, className, classfileBuffer);
        }

        return null;
    }

    private byte[] transformTitleScreen(ClassLoader loader, String className, byte[] classfileBuffer) {
        try {
            ClassReader cr = new ClassReader(classfileBuffer);
            TitleScreenAnalyzer analyzer = new TitleScreenAnalyzer();
            cr.accept(analyzer, 0);

            if (analyzer.initMethod == null || analyzer.renderMethod == null) {
                System.err.println("[VYNX-INGAME] Detected TitleScreen (" + className
                        + ") but could not locate init/render methods: init="
                        + analyzer.initMethod + " render=" + analyzer.renderMethod);
                return null;
            }

            // Cache Screen superclass signatures so JoinMultiplayerScreen can override them even if it doesn't!
            cachedScreenSuper = analyzer.superName;
            cachedRenderMethod = analyzer.renderMethod;
            cachedRenderDesc = analyzer.renderDesc;
            cachedRenderSingleArg = analyzer.renderIsSingleArg;
            cachedMouseMethod = analyzer.mouseMethod;
            cachedMouseDesc = analyzer.mouseDesc;

            System.out.println("[VYNX-INGAME] Instrumenting TitleScreen: " + className
                    + " | init=" + analyzer.initMethod + "()V"
                    + " | render=" + analyzer.renderMethod + analyzer.renderDesc
                    + " | mouse=" + analyzer.mouseMethod + analyzer.mouseDesc);

            final ClassLoader targetLoader = loader != null ? loader : ClassLoader.getSystemClassLoader();
            ClassWriter cw = createSafeClassWriter(cr, targetLoader);
            ClassVisitor cv = new ClassVisitor(Opcodes.ASM9, cw) {
                @Override
                public MethodVisitor visitMethod(int access, String name, String desc, String sig, String[] ex) {
                    MethodVisitor mv = super.visitMethod(access, name, desc, sig, ex);
                    if ((access & Opcodes.ACC_STATIC) != 0) {
                        return mv;
                    }
                    if (name.equals(analyzer.initMethod) && "()V".equals(desc)) {
                        return new MethodVisitor(Opcodes.ASM9, mv) {
                            @Override
                            public void visitInsn(int opcode) {
                                if (opcode == Opcodes.RETURN) {
                                    mv.visitVarInsn(Opcodes.ALOAD, 0);
                                    mv.visitMethodInsn(
                                            Opcodes.INVOKESTATIC,
                                            "vynx/agent/VynxHook",
                                            "onTitleInit",
                                            "(Ljava/lang/Object;)V",
                                            false);
                                }
                                super.visitInsn(opcode);
                            }
                        };
                    }
                    if (name.equals(analyzer.renderMethod) && desc.equals(analyzer.renderDesc)) {
                        final boolean isSingleArg = analyzer.renderIsSingleArg;
                        return new MethodVisitor(Opcodes.ASM9, mv) {
                            @Override
                            public void visitInsn(int opcode) {
                                if (opcode == Opcodes.RETURN) {
                                    emitRenderHook(mv, "vynx/agent/VynxHook", "onTitleRender", "onTitleRenderSingle", isSingleArg);
                                }
                                super.visitInsn(opcode);
                            }
                        };
                    }
                    if (analyzer.mouseMethod != null && name.equals(analyzer.mouseMethod) && desc.equals(analyzer.mouseDesc)) {
                        final boolean isClassic = "(DDI)Z".equals(desc);
                        return new MethodVisitor(Opcodes.ASM9, mv) {
                            @Override
                            public void visitCode() {
                                super.visitCode();
                                emitMouseHookPrefix(mv, "vynx/agent/VynxHook", "onTitleClickClassic", "onTitleClickModern", isClassic);
                            }
                        };
                    }
                    return mv;
                }
            };
            cr.accept(cv, ClassReader.SKIP_FRAMES);
            return cw.toByteArray();
        } catch (Throwable t) {
            System.err.println("[VYNX-INGAME] Error instrumenting TitleScreen: " + t);
            t.printStackTrace();
            return null;
        }
    }

    private byte[] transformMultiplayerScreen(ClassLoader loader, String className, byte[] classfileBuffer) {
        try {
            ClassReader cr = new ClassReader(classfileBuffer);
            MultiplayerAnalyzer mp = new MultiplayerAnalyzer();
            cr.accept(mp, 0);

            if (mp.initMethod == null) {
                System.err.println("[VYNX-INGAME] Detected MultiplayerScreen (" + className + ") but init not found.");
                return null;
            }

            final String superName = mp.superName != null ? mp.superName : cachedScreenSuper;
            final String renderMethod = mp.renderMethod != null ? mp.renderMethod : cachedRenderMethod;
            final String renderDesc = mp.renderDesc != null ? mp.renderDesc : cachedRenderDesc;
            final boolean renderSingleArg = mp.renderMethod != null ? mp.renderIsSingleArg : cachedRenderSingleArg;
            final boolean hasOwnRender = mp.renderMethod != null;

            final String mouseMethod = mp.mouseMethod != null ? mp.mouseMethod : cachedMouseMethod;
            final String mouseDesc = mp.mouseDesc != null ? mp.mouseDesc : cachedMouseDesc;
            final boolean hasOwnMouse = mp.mouseMethod != null;

            if (renderMethod == null || renderDesc == null) {
                System.err.println("[VYNX-INGAME] Detected MultiplayerScreen (" + className + ") but render sig unknown.");
                return null;
            }

            System.out.println("[VYNX-INGAME] Instrumenting MultiplayerScreen: " + className
                    + " | init=" + mp.initMethod + "()V"
                    + " | reposition=" + mp.repositionMethod
                    + " | render=" + renderMethod + renderDesc + (hasOwnRender ? " (hook)" : " (override)")
                    + " | mouse=" + mouseMethod + mouseDesc + (hasOwnMouse ? " (hook)" : " (override)"));

            final ClassLoader targetLoader = loader != null ? loader : ClassLoader.getSystemClassLoader();
            ClassWriter cw = createSafeClassWriter(cr, targetLoader);
            ClassVisitor cv = new ClassVisitor(Opcodes.ASM9, cw) {
                @Override
                public MethodVisitor visitMethod(int access, String name, String desc, String sig, String[] ex) {
                    MethodVisitor mv = super.visitMethod(access, name, desc, sig, ex);
                    if ((access & Opcodes.ACC_STATIC) != 0) {
                        return mv;
                    }
                    if ((name.equals(mp.initMethod) || name.equals(mp.repositionMethod)) && "()V".equals(desc)) {
                        return new MethodVisitor(Opcodes.ASM9, mv) {
                            @Override
                            public void visitInsn(int opcode) {
                                if (opcode == Opcodes.RETURN) {
                                    mv.visitVarInsn(Opcodes.ALOAD, 0);
                                    mv.visitMethodInsn(
                                            Opcodes.INVOKESTATIC,
                                            "vynx/agent/VynxMultiplayerHook",
                                            "onMpInit",
                                            "(Ljava/lang/Object;)V",
                                            false);
                                }
                                super.visitInsn(opcode);
                            }
                        };
                    }
                    if (hasOwnRender && name.equals(renderMethod) && desc.equals(renderDesc)) {
                        return new MethodVisitor(Opcodes.ASM9, mv) {
                            @Override
                            public void visitInsn(int opcode) {
                                if (opcode == Opcodes.RETURN) {
                                    emitRenderHook(mv, "vynx/agent/VynxMultiplayerHook", "onMpRender", "onMpRenderSingle", renderSingleArg);
                                }
                                super.visitInsn(opcode);
                            }
                        };
                    }
                    if (hasOwnMouse && mouseMethod != null && name.equals(mouseMethod) && desc.equals(mouseDesc)) {
                        final boolean isClassic = "(DDI)Z".equals(mouseDesc);
                        return new MethodVisitor(Opcodes.ASM9, mv) {
                            @Override
                            public void visitCode() {
                                super.visitCode();
                                emitMouseHookPrefix(mv, "vynx/agent/VynxMultiplayerHook", "onMpClickClassic", "onMpClickModern", isClassic);
                            }
                        };
                    }
                    return mv;
                }

                @Override
                public void visitEnd() {
                    if (!hasOwnRender && superName != null) {
                        MethodVisitor mv = super.visitMethod(Opcodes.ACC_PUBLIC, renderMethod, renderDesc, null, null);
                        mv.visitCode();
                        mv.visitVarInsn(Opcodes.ALOAD, 0);
                        mv.visitVarInsn(Opcodes.ALOAD, 1);
                        if (!renderSingleArg) {
                            mv.visitVarInsn(Opcodes.ILOAD, 2);
                            mv.visitVarInsn(Opcodes.ILOAD, 3);
                            mv.visitVarInsn(Opcodes.FLOAD, 4);
                        }
                        mv.visitMethodInsn(Opcodes.INVOKESPECIAL, superName, renderMethod, renderDesc, false);
                        emitRenderHook(mv, "vynx/agent/VynxMultiplayerHook", "onMpRender", "onMpRenderSingle", renderSingleArg);
                        mv.visitInsn(Opcodes.RETURN);
                        mv.visitMaxs(0, 0);
                        mv.visitEnd();
                    }
                    if (!hasOwnMouse && superName != null && mouseMethod != null && mouseDesc != null) {
                        boolean isClassic = "(DDI)Z".equals(mouseDesc);
                        MethodVisitor mv = super.visitMethod(Opcodes.ACC_PUBLIC, mouseMethod, mouseDesc, null, null);
                        mv.visitCode();
                        emitMouseHookPrefix(mv, "vynx/agent/VynxMultiplayerHook", "onMpClickClassic", "onMpClickModern", isClassic);
                        mv.visitVarInsn(Opcodes.ALOAD, 0);
                        if (isClassic) {
                            mv.visitVarInsn(Opcodes.DLOAD, 1);
                            mv.visitVarInsn(Opcodes.DLOAD, 3);
                            mv.visitVarInsn(Opcodes.ILOAD, 5);
                        } else {
                            mv.visitVarInsn(Opcodes.ALOAD, 1);
                            mv.visitVarInsn(Opcodes.ILOAD, 2);
                        }
                        mv.visitMethodInsn(Opcodes.INVOKESPECIAL, superName, mouseMethod, mouseDesc, false);
                        mv.visitInsn(Opcodes.IRETURN);
                        mv.visitMaxs(0, 0);
                        mv.visitEnd();
                    }
                    super.visitEnd();
                }
            };
            cr.accept(cv, ClassReader.SKIP_FRAMES);
            return cw.toByteArray();
        } catch (Throwable t) {
            System.err.println("[VYNX-INGAME] Error instrumenting MultiplayerScreen: " + t);
            t.printStackTrace();
            return null;
        }
    }

    private static ClassWriter createSafeClassWriter(ClassReader cr, final ClassLoader targetLoader) {
        return new ClassWriter(cr, ClassWriter.COMPUTE_FRAMES) {
            @Override
            protected ClassLoader getClassLoader() {
                return targetLoader;
            }

            @Override
            protected String getCommonSuperClass(String type1, String type2) {
                try {
                    return super.getCommonSuperClass(type1, type2);
                } catch (Throwable ignored) {
                    return "java/lang/Object";
                }
            }
        };
    }

    private static void emitRenderHook(MethodVisitor mv, String owner, String multiName, String singleName, boolean isSingleArg) {
        if (isSingleArg) {
            mv.visitVarInsn(Opcodes.ALOAD, 0);
            mv.visitVarInsn(Opcodes.ALOAD, 1);
            mv.visitMethodInsn(Opcodes.INVOKESTATIC, owner, singleName, "(Ljava/lang/Object;Ljava/lang/Object;)V", false);
        } else {
            mv.visitVarInsn(Opcodes.ALOAD, 0);
            mv.visitVarInsn(Opcodes.ALOAD, 1);
            mv.visitVarInsn(Opcodes.ILOAD, 2);
            mv.visitVarInsn(Opcodes.ILOAD, 3);
            mv.visitVarInsn(Opcodes.FLOAD, 4);
            mv.visitMethodInsn(Opcodes.INVOKESTATIC, owner, multiName, "(Ljava/lang/Object;Ljava/lang/Object;IIF)V", false);
        }
    }

    private static void emitMouseHookPrefix(MethodVisitor mv, String owner, String classicName, String modernName, boolean isClassic) {
        Label cont = new Label();
        mv.visitVarInsn(Opcodes.ALOAD, 0);
        if (isClassic) {
            mv.visitVarInsn(Opcodes.DLOAD, 1);
            mv.visitVarInsn(Opcodes.DLOAD, 3);
            mv.visitVarInsn(Opcodes.ILOAD, 5);
            mv.visitMethodInsn(Opcodes.INVOKESTATIC, owner, classicName, "(Ljava/lang/Object;DDI)Z", false);
        } else {
            mv.visitVarInsn(Opcodes.ALOAD, 1);
            mv.visitVarInsn(Opcodes.ILOAD, 2);
            mv.visitMethodInsn(Opcodes.INVOKESTATIC, owner, modernName, "(Ljava/lang/Object;Ljava/lang/Object;Z)Z", false);
        }
        mv.visitJumpInsn(Opcodes.IFEQ, cont);
        mv.visitInsn(Opcodes.ICONST_1);
        mv.visitInsn(Opcodes.IRETURN);
        mv.visitLabel(cont);
    }

    private static final class TitleScreenAnalyzer extends ClassVisitor {
        String superName;
        String initMethod;
        String renderMethod;
        String renderDesc;
        boolean renderIsSingleArg = false;
        String mouseMethod;
        String mouseDesc;

        TitleScreenAnalyzer() {
            super(Opcodes.ASM9);
        }

        @Override
        public void visit(int version, int access, String name, String signature, String superName, String[] interfaces) {
            this.superName = superName;
        }

        @Override
        public MethodVisitor visitMethod(int access, final String name, final String desc, String sig, String[] ex) {
            if ((access & Opcodes.ACC_STATIC) != 0) return null;

            if ("()V".equals(desc) && !"<init>".equals(name)) {
                return new MethodVisitor(Opcodes.ASM9) {
                    boolean hasOptions = false;
                    boolean hasQuit = false;
                    @Override
                    public void visitLdcInsn(Object value) {
                        if ("menu.options".equals(value)) hasOptions = true;
                        else if ("menu.quit".equals(value)) hasQuit = true;
                    }
                    @Override
                    public void visitEnd() {
                        if (hasOptions && hasQuit) initMethod = name;
                    }
                };
            }
            if (desc.startsWith("(L") && desc.endsWith(";IIF)V")) {
                return new MethodVisitor(Opcodes.ASM9) {
                    boolean callsSuperSame = false;
                    @Override
                    public void visitMethodInsn(int opcode, String owner, String mName, String mDesc, boolean itf) {
                        if (opcode == Opcodes.INVOKESPECIAL && owner.equals(superName)
                                && mName.equals(name) && mDesc.equals(desc)) {
                            callsSuperSame = true;
                        }
                    }
                    @Override
                    public void visitEnd() {
                        if (callsSuperSame) {
                            renderMethod = name;
                            renderDesc = desc;
                            renderIsSingleArg = false;
                        }
                    }
                };
            }
            if (renderMethod == null && desc.startsWith("(L") && desc.endsWith(";)V")
                    && !"<init>".equals(name) && !"extractBackground".equals(name)) {
                return new MethodVisitor(Opcodes.ASM9) {
                    boolean callsSuperSame = false;
                    @Override
                    public void visitMethodInsn(int opcode, String owner, String mName, String mDesc, boolean itf) {
                        if (opcode == Opcodes.INVOKESPECIAL && owner.equals(superName)
                                && mName.equals(name) && mDesc.equals(desc)) {
                            callsSuperSame = true;
                        }
                    }
                    @Override
                    public void visitEnd() {
                        if (callsSuperSame && (renderMethod == null || "extractRenderState".equals(name))) {
                            renderMethod = name;
                            renderDesc = desc;
                            renderIsSingleArg = true;
                        }
                    }
                };
            }
            if ("(DDI)Z".equals(desc)) {
                mouseMethod = name;
                mouseDesc = desc;
            } else if (mouseMethod == null && desc.startsWith("(L") && desc.endsWith(";Z)Z")) {
                return new MethodVisitor(Opcodes.ASM9) {
                    boolean callsSuperSame = false;
                    @Override
                    public void visitMethodInsn(int opcode, String owner, String mName, String mDesc, boolean itf) {
                        if (opcode == Opcodes.INVOKESPECIAL && owner.equals(superName)
                                && mName.equals(name) && mDesc.equals(desc)) {
                            callsSuperSame = true;
                        }
                    }
                    @Override
                    public void visitEnd() {
                        if (callsSuperSame && mouseMethod == null) {
                            mouseMethod = name;
                            mouseDesc = desc;
                        }
                    }
                };
            }
            return null;
        }
    }

    private static final class MultiplayerAnalyzer extends ClassVisitor {
        String superName;
        String initMethod;
        String repositionMethod;
        String renderMethod;
        String renderDesc;
        boolean renderIsSingleArg = false;
        String mouseMethod;
        String mouseDesc;

        MultiplayerAnalyzer() {
            super(Opcodes.ASM9);
        }

        @Override
        public void visit(int version, int access, String name, String signature, String superName, String[] interfaces) {
            this.superName = superName;
        }

        @Override
        public MethodVisitor visitMethod(int access, final String name, final String desc, String sig, String[] ex) {
            if ((access & Opcodes.ACC_STATIC) != 0) return null;

            if ("()V".equals(desc) && !"<init>".equals(name)) {
                if ("repositionElements".equals(name)) {
                    repositionMethod = name;
                }
                return new MethodVisitor(Opcodes.ASM9) {
                    boolean hasSelect = false;
                    boolean hasAdd = false;
                    boolean callsArrange = false;
                    @Override
                    public void visitLdcInsn(Object value) {
                        if ("selectServer.select".equals(value)) hasSelect = true;
                        else if ("selectServer.add".equals(value)) hasAdd = true;
                    }
                    @Override
                    public void visitMethodInsn(int opcode, String owner, String mName, String mDesc, boolean itf) {
                        if ("arrangeElements".equals(mName) && "()V".equals(mDesc)) {
                            callsArrange = true;
                        }
                    }
                    @Override
                    public void visitEnd() {
                        if (hasSelect && hasAdd) {
                            initMethod = name;
                        } else if (callsArrange && repositionMethod == null && !name.equals(initMethod)) {
                            repositionMethod = name;
                        }
                    }
                };
            }
            if (desc.startsWith("(L") && desc.endsWith(";IIF)V")) {
                return new MethodVisitor(Opcodes.ASM9) {
                    boolean callsSuperSame = false;
                    @Override
                    public void visitMethodInsn(int opcode, String owner, String mName, String mDesc, boolean itf) {
                        if (opcode == Opcodes.INVOKESPECIAL && owner.equals(superName)
                                && mName.equals(name) && mDesc.equals(desc)) {
                            callsSuperSame = true;
                        }
                    }
                    @Override
                    public void visitEnd() {
                        if (callsSuperSame) {
                            renderMethod = name;
                            renderDesc = desc;
                            renderIsSingleArg = false;
                        }
                    }
                };
            }
            if (renderMethod == null && desc.startsWith("(L") && desc.endsWith(";)V")
                    && !"<init>".equals(name) && !"extractBackground".equals(name)) {
                return new MethodVisitor(Opcodes.ASM9) {
                    boolean callsSuperSame = false;
                    @Override
                    public void visitMethodInsn(int opcode, String owner, String mName, String mDesc, boolean itf) {
                        if (opcode == Opcodes.INVOKESPECIAL && owner.equals(superName)
                                && mName.equals(name) && mDesc.equals(desc)) {
                            callsSuperSame = true;
                        }
                    }
                    @Override
                    public void visitEnd() {
                        if (callsSuperSame && (renderMethod == null || "extractRenderState".equals(name))) {
                            renderMethod = name;
                            renderDesc = desc;
                            renderIsSingleArg = true;
                        }
                    }
                };
            }
            if ("(DDI)Z".equals(desc)) {
                mouseMethod = name;
                mouseDesc = desc;
            } else if (mouseMethod == null && desc.startsWith("(L") && desc.endsWith(";Z)Z")) {
                return new MethodVisitor(Opcodes.ASM9) {
                    boolean callsSuperSame = false;
                    @Override
                    public void visitMethodInsn(int opcode, String owner, String mName, String mDesc, boolean itf) {
                        if (opcode == Opcodes.INVOKESPECIAL && owner.equals(superName)
                                && mName.equals(name) && mDesc.equals(desc)) {
                            callsSuperSame = true;
                        }
                    }
                    @Override
                    public void visitEnd() {
                        if (callsSuperSame && mouseMethod == null) {
                            mouseMethod = name;
                            mouseDesc = desc;
                        }
                    }
                };
            }
            return null;
        }
    }
}
