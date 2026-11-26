using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.Linq;
using System.Text;
using System.Threading;
using System.Threading.Tasks;
using System.Web.Script.Serialization;
using System.Windows;
using System.Windows.Media;
using System.Windows.Media.Imaging;

internal static class GuiTests
{
    private static readonly JavaScriptSerializer Json = new JavaScriptSerializer();
    private static int failures;

    [STAThread]
    private static int Main(string[] args)
    {
        Console.OutputEncoding = new UTF8Encoding(false);
        if (args.Length > 0 && args[0] == "--late-marker") { Thread.Sleep(900); File.WriteAllText(args[1], "survived"); return 0; }
        if (args.Length > 0 && args[0] == "--echo-args") { Console.WriteLine(Json.Serialize(args.Skip(1).ToArray())); return 0; }
        if (args.Length > 0 && args[0] == "--install-provider") {
            string modeFile = Path.Combine(args[2], "install-mode");
            string mode = File.Exists(modeFile) ? File.ReadAllText(modeFile) : "ok";
            Console.WriteLine("installer ready"); Console.Out.Flush();
            if (mode == "slow") Thread.Sleep(15000);
            if (mode == "fail") { Console.Error.WriteLine("installer failed"); return 7; }
            if (mode != "missing") File.WriteAllText(Path.Combine(args[2], "antigravity-installed"), "yes");
            return 0;
        }
        if (args.Length > 0 && args[0] == "--login-provider") {
            Console.WriteLine("Open https://auth.example.com/device to sign in.");
            Console.Out.Flush();
            File.WriteAllText(Path.Combine(args[2], "codex-logged-in"), "yes");
            return 0;
        }
        if (args.Length > 0 && args[0] == "--storage-dir") return Fixture(args);

        string executable = System.Reflection.Assembly.GetExecutingAssembly().Location;
        string target = Path.GetFullPath(Path.Combine(Environment.CurrentDirectory, "target"));
        string root = Path.Combine(target, "Orchestra GUI test " + Guid.NewGuid().ToString("N"));
        Directory.CreateDirectory(root);

        try {
            TestArguments(executable);
            TestDefaultWorkspaceResolution();
            TestInstallerArguments();

            var app = new Application();
            app.ShutdownMode = ShutdownMode.OnMainWindowClose;
            var window = new OrchestraWindow(executable, root, false,
                key => new ProcessStartInfo(executable, "--install-provider " + key + " " + OrchestraDesktop.Quote(root)),
                key => new ProcessStartInfo(executable, "--login-provider " + key + " " + OrchestraDesktop.Quote(root)));
            window.Loaded += async delegate {
                try { await TestWindow(window); }
                catch (Exception error) { failures++; Console.Error.WriteLine(error); }
                finally {
                    window.Close();
                }
            };
            app.Run(window);
        } catch (Exception error) {
            failures++;
            Console.Error.WriteLine(error);
        } finally {
            if (Path.GetDirectoryName(Path.GetFullPath(root)) != target) throw new InvalidOperationException("Test cleanup escaped target.");
            Directory.Delete(root, true);
        }

        Console.WriteLine(failures == 0 ? "GUI: all checks passed" : "GUI: checks failed");
        return failures == 0 ? 0 : 1;
    }

    private static void Check(bool condition, string message)
    {
        if (!condition) throw new Exception(message);
        Console.WriteLine("PASS: " + message);
    }

    private static void TestArguments(string executable)
    {
        string[] expected = { "", "unquoted", "space here", "quote\"here", @"C:\path with spaces\", "line one\nline two", "& echo unsafe | <file>", @"slashes\\\" + "\"end", "Español: acción" };
        string arguments = "--echo-args " + String.Join(" ", expected.Select(OrchestraDesktop.Quote));
        using (var process = Process.Start(new ProcessStartInfo(executable, arguments) {
            UseShellExecute = false, CreateNoWindow = true, RedirectStandardOutput = true, StandardOutputEncoding = Encoding.UTF8
        })) {
            string raw = process.StandardOutput.ReadToEnd();
            process.WaitForExit();
            var actual = (object[])Json.DeserializeObject(raw);
            Check(process.ExitCode == 0 && expected.SequenceEqual(actual.Cast<string>()), "Windows argument quoting round-trips prompts, Unicode and shell characters");
        }
    }

    private static void TestDefaultWorkspaceResolution()
    {
        string distPath = Path.Combine(Environment.CurrentDirectory, "dist", "Orchestra");
        string resolved = OrchestraDesktop.ResolveDefaultWorkspace(distPath, distPath);
        Check(String.Equals(Path.GetFullPath(resolved), Path.GetFullPath(Environment.CurrentDirectory), StringComparison.OrdinalIgnoreCase),
            "Launching from dist/Orchestra defaults workspace to parent project root");
        resolved = OrchestraDesktop.ResolveDefaultWorkspace(@"C:\Program Files\WindowsApps\host\app", distPath);
        Check(String.Equals(Path.GetFullPath(resolved), Path.GetFullPath(Environment.CurrentDirectory), StringComparison.OrdinalIgnoreCase),
            "Launching from a protected host folder still uses the project next to dist");
    }

    private static async Task TestWindow(OrchestraWindow window)
    {
        window.TriggerDetect();
        await window.CurrentOperation;
        Check(window.OutputText.Contains("Sesión iniciada") && window.OutputText.Contains("No instalado"),
            "Detection shows installed providers and authentication");
        Check(window.ProviderActionText("antigravity") == "Instalar", "Antigravity appears as a provider and offers Install when missing");
        Check(window.ProviderActionText("codex") == "Login",
            "Missing providers offer Install and installed providers offer Login");
        Check(!window.HasProviderCard("gemini") && window.HasProviderCard("antigravity"),
            "Gemini is no longer shown as a provider");
        await TestInstallation(window);
        await TestModalLoginAndUnknownAuthStatus(window);

        string prompt = "Una tarea con \"comillas\", & caracteres\nsegunda línea y ruta C:\\final\\";
        window.SwitchMode(WorkspaceMode.Run);
        window.PromptText = prompt;
        window.AgentIndex = 1;
        window.TriggerPrimaryAction();
        await window.CurrentOperation;
        Check(window.StatusText.StartsWith("Completado") && window.OutputText.TrimEnd() == prompt,
            "Run preserves prompt and displays streamed text without duplication");
        Check(window.LogText.Contains("fixture diagnostic"),
            "Provider diagnostics remain visible in Registro");
        Check(window.ActiveSessionId == "11111111-1111-1111-1111-111111111111",
            "Run captures and retains active session_id from streamed events");

        window.PromptText = "segundo turno";
        window.TriggerPrimaryAction();
        await window.CurrentOperation;
        Check(window.StatusText.StartsWith("Completado") && window.ActiveSessionId == "11111111-1111-1111-1111-111111111111",
            "Follow-up turn in Ejecutar automatically reuses --session");

        window.StartNewSession();
        Check(window.ActiveSessionId == null,
            "StartNewSession clears active session so the next run starts fresh");

        window.SwitchMode(WorkspaceMode.Plan);
        window.TriggerPrimaryAction();
        await window.CurrentOperation;
        Check(window.OutputText.Contains("PLAN VALIDADO") && window.OutputText.Contains("Primera tarea"),
            "Planning displays task descriptions and acceptance criteria");

        window.TriggerRunPlan();
        await window.CurrentOperation;
        Check(window.OutputText.Contains("PLAN COMPLETADO") && window.OutputText.Contains("t1"),
            "Plan execution uses isolated worktrees and honors selected permissions");
        Check(window.PlanMap != null && window.PlanMap.CountIn("completed") == 1,
            "Plan execution is drawn on the live map from streamed events");

        window.SwitchMode(WorkspaceMode.Parallel);
        window.PromptText = "Resume el README\nPropón tests para el router\n\n";
        window.PerAgentIndex = 0;
        window.TriggerPrimaryAction();
        var mapDeadline = DateTime.UtcNow.AddSeconds(10);
        while ((window.PlanMap == null || window.PlanMap.CountIn("running") < 2) && DateTime.UtcNow < mapDeadline) await Task.Delay(20);
        Check(window.PlanMap != null && window.PlanMap.CountIn("running") == 2,
            "Parallel conversations appear on the map while they run");
        window.PlanMap.ShowLanes(true);
        window.UpdateLayout();
        await Task.Delay(120);
        SaveVisualScreenshot(window, Path.Combine(Environment.CurrentDirectory, "target", "gui-map-lanes-running.png"));
        await window.CurrentOperation;
        var map = window.PlanMap;
        Check(map.TaskCount == 2 && map.CountIn("completed") == 2 && map.AgentsUsed.Count() == 2,
            "Parallel conversations finish on the map, spread across two agents");
        Check(window.OutputText.Contains("CONVERSACIONES COMPLETADAS") && window.OutputText.Contains("Resumen listo") && window.OutputText.Contains("Tests propuestos"),
            "Parallel summary includes every conversation's answer");
        map.ShowLanes(false);
        map.SelectTask("c2");
        window.UpdateLayout();
        await Task.Delay(120);
        SaveVisualScreenshot(window, Path.Combine(Environment.CurrentDirectory, "target", "gui-map-graph.png"));

        window.SwitchMode(WorkspaceMode.Sessions);
        window.TriggerSessions();
        await window.CurrentOperation;
        Check(window.OutputText.Contains("SESIONES DEL PROYECTO") && window.OutputText.Contains("Todavía no hay sesiones"),
            "Sessions handles an empty project");

        string savedSessionMarker = Path.Combine(window.FolderPath, "saved-session");
        File.WriteAllText(savedSessionMarker, "yes");
        window.TriggerSessions();
        await window.CurrentOperation;
        Check(window.OutputText.Contains("Hola previo") && window.TriggerOpenSession("22222222-2222-2222-2222-222222222222")
            && window.ActiveSessionId == "22222222-2222-2222-2222-222222222222" && window.OutputText.Contains("Respuesta previa"),
            "Sessions allows opening and continuing a persisted session");
        File.Delete(savedSessionMarker);
        window.StartNewSession();

        window.SwitchMode(WorkspaceMode.Memory);
        window.TriggerMemory();
        await window.CurrentOperation;
        Check(window.OutputText.Contains("Memoria de prueba"),
            "Memory displays the stored summary");

        await window.ExecuteAsync("failure", new List<string> { "fail" }, false);
        Check(window.StatusText.StartsWith("Ha fallado") && window.LogText.Contains("expected failure"),
            "Nonzero CLI exit is shown as failure");

        window.CurrentOperation = window.ExecuteAsync("run", new List<string> { "run", "--", "slow" }, true);
        var deadline = DateTime.UtcNow.AddSeconds(5);
        while (!window.OutputText.Contains("ready") && DateTime.UtcNow < deadline) await Task.Delay(25);
        Check(window.OutputText.Contains("ready"),
            "Slow execution starts without freezing the interface");

        var stopTime = Stopwatch.StartNew();
        await window.StopAsync();
        await window.CurrentOperation;
        Check(window.StatusText.StartsWith("Cancelado") && stopTime.Elapsed < TimeSpan.FromSeconds(5),
            "Cancel stops the CLI process within five seconds and restores the interface");

        await Task.Delay(1100);
        Check(!File.Exists(Path.Combine(window.FolderPath, "late.txt")),
            "Cancelled descendant cannot write a delayed file");
        Check(window.PrimaryActionEnabled && !window.StopActionEnabled,
            "Controls recover after cancellation");

        Check(!Enum.GetNames(typeof(WorkspaceMode)).Contains("Documents"), "Document editor is temporarily removed from navigation");

        // Final visual check in Ágora mode (captures full WPF high-DPI screenshot!)
        window.TriggerDetect();
        await window.CurrentOperation;
        window.SwitchMode(WorkspaceMode.Agora);
        window.PromptText = "Adoptar caché local SQLite para resultados de validación en Orchestra.";
        window.TriggerPrimaryAction();
        await window.CurrentOperation;
        Check(window.OutputText.Contains("ÁGORA MULTIAGENTE") && window.OutputText.Contains("RONDA 1") && window.OutputText.Contains("RONDA 2") && window.OutputText.Contains("SÍNTESIS DEL ÁGORA"),
            "Agora runs multi-round debate and displays rounds plus synthesis");

        window.UpdateLayout();
        await Task.Delay(180);
        SaveVisualScreenshot(window, Path.Combine(Environment.CurrentDirectory, "target", "gui-smoke.png"));
        window.CurrentOperation = Task.FromResult(0);
    }

    private static void TestInstallerArguments()
    {
        foreach (string provider in new[] { "codex", "claude", "antigravity" }) {
            var info = OrchestraWindow.OfficialInstallerStartInfo(provider);
            Check(info.FileName.EndsWith(@"WindowsPowerShell\v1.0\powershell.exe") &&
                info.Arguments.Contains("-File ") && info.Arguments.EndsWith("-Provider " + provider),
                "Official installer uses a fixed PowerShell script for " + provider);
        }
        bool rejected = false;
        try { OrchestraWindow.OfficialInstallerStartInfo("antigravity & echo unsafe"); }
        catch (ArgumentException) { rejected = true; }
        Check(rejected, "Installer rejects unknown providers before launching commands");
        rejected = false;
        try { OrchestraWindow.OfficialInstallerStartInfo("gemini"); }
        catch (ArgumentException) { rejected = true; }
        Check(rejected, "Installer no longer offers Gemini");
    }

    private static async Task TestInstallation(OrchestraWindow window)
    {
        string mode = Path.Combine(window.FolderPath, "install-mode");
        string marker = Path.Combine(window.FolderPath, "antigravity-installed");
        foreach (string failure in new[] { "fail", "missing", "slow" }) {
            File.WriteAllText(mode, failure);
            window.TriggerInstall("antigravity");
            if (failure == "slow") {
                var deadline = DateTime.UtcNow.AddSeconds(5);
                while (!window.LogText.Contains("installer ready") && DateTime.UtcNow < deadline) await Task.Delay(20);
                Check(window.LogText.Contains("installer ready") && window.StopActionEnabled,
                    "Installation streams progress without blocking the GUI");
                await window.StopAsync();
            }
            await window.CurrentOperation;
            Check(!File.Exists(marker) && window.ProviderActionText("antigravity") == "Instalar" &&
                (failure == "fail" ? window.StatusText.StartsWith("Ha fallado") :
                failure == "missing" ? window.StatusText.Contains("no se detecta") : window.StatusText.StartsWith("Cancelado")),
                "Installation does not report success after " + failure);
        }
        File.Delete(mode);
        window.TriggerInstall("antigravity");
        await window.CurrentOperation;
        Check(File.Exists(marker) && window.StatusText.StartsWith("Instalado: antigravity") &&
            window.ProviderActionText("antigravity") == "Login" && window.LogText.Contains("installer ready"),
            "Installation re-detects the provider, preserves its log and enables Login");
        File.Delete(marker);
        window.TriggerDetect();
        await window.CurrentOperation;
    }

    private static async Task TestModalLoginAndUnknownAuthStatus(OrchestraWindow window)
    {
        // Unknown auth status (Antigravity CLI) must NOT render as amber warning.
        string agyMarker = Path.Combine(window.FolderPath, "antigravity-installed");
        File.WriteAllText(agyMarker, "yes");
        window.TriggerDetect();
        await window.CurrentOperation;
        var agyDot = window.ProviderDotColor("antigravity");
        Check(agyDot == (Color)ColorConverter.ConvertFromString("#2563EB"),
            "Unknown auth renders as neutral blue installed dot, not amber warning");
        File.Delete(agyMarker);

        // Reject unknown provider names in login command builder.
        bool rejected = false;
        try { OrchestraWindow.OfficialLoginStartInfo("codex & calc"); }
        catch (ArgumentException) { rejected = true; }
        Check(rejected, "Modal login rejects unknown provider names");
        rejected = false;
        try { OrchestraWindow.OfficialLoginStartInfo("gemini"); }
        catch (ArgumentException) { rejected = true; }
        Check(rejected, "Login no longer offers Gemini");

        // Extract safe HTTPS/localhost URLs and reject unsafe schemes.
        Check(ProviderLoginDialog.ExtractAuthUrl("Visit https://auth.example.com/login.") == "https://auth.example.com/login"
            && ProviderLoginDialog.ExtractAuthUrl("file:///C:/Windows/cmd.exe") == null,
            "Login dialog extracts only safe HTTPS/localhost auth URLs");

        // Modal login runs with no console, extracts auth URL, closes on exit 0 and re-detects.
        window.TriggerLogin("codex");
        await window.CurrentOperation;
        Check(window.LastLoginUrl == "https://auth.example.com/device"
            && File.Exists(Path.Combine(window.FolderPath, "codex-logged-in")),
            "Modal login completes without opening a console and re-runs detection");
    }

    private static void SaveVisualScreenshot(FrameworkElement element, string path)
    {
        int w = Math.Max(1, (int)Math.Round(element.ActualWidth));
        int h = Math.Max(1, (int)Math.Round(element.ActualHeight));
        var rtb = new RenderTargetBitmap(w, h, 96, 96, PixelFormats.Pbgra32);
        rtb.Render(element);
        var encoder = new PngBitmapEncoder();
        encoder.Frames.Add(BitmapFrame.Create(rtb));
        using (var fs = File.Create(path)) encoder.Save(fs);
    }

    private static int Fixture(string[] args)
    {
        Console.OutputEncoding = new UTF8Encoding(false);
        string command = args[2];
        if (command == "detect") {
            bool agy = File.Exists(Path.Combine(Path.GetDirectoryName(Path.GetDirectoryName(args[1])), "antigravity-installed"));
            Console.WriteLine("[{\"agent\":\"codex\",\"display_name\":\"OpenAI Codex CLI\",\"availability\":{\"installed\":true,\"version\":\"0.114.0\"},\"auth\":{\"status\":\"authenticated\"}},{\"agent\":\"claude\",\"display_name\":\"Claude Code\",\"availability\":{\"installed\":true,\"version\":\"2.1.12\"},\"auth\":{\"status\":\"authenticated\"}},{\"agent\":\"antigravity\",\"display_name\":\"Google Antigravity CLI\",\"availability\":{\"installed\":" + (agy ? "true" : "false") + "},\"auth\":{\"status\":\"" + (agy ? "unknown" : "unauthenticated") + "\"}}]");
            return 0;
        }
        if (command == "fail") { Console.Error.WriteLine("expected failure"); return 7; }
        if (command == "sessions") {
            string project = Path.GetDirectoryName(Path.GetDirectoryName(args[1]));
            if (File.Exists(Path.Combine(project, "saved-session"))) {
                Console.WriteLine(Json.Serialize(new object[] {
                    new {
                        id = "22222222-2222-2222-2222-222222222222",
                        working_dir = project,
                        active_agent = "codex",
                        turns = new object[] {
                            new { agent = "codex", prompt = "Hola previo", response = "Respuesta previa" }
                        }
                    }
                }));
            } else {
                Console.WriteLine("[]");
            }
            return 0;
        }
        if (command == "memory") { Console.WriteLine("Memoria de prueba"); return 0; }
        if (command == "plan") { Console.WriteLine("{\"plan\":{\"goal\":\"Objetivo de prueba\",\"tasks\":[{\"id\":\"t1\",\"title\":\"Primera tarea\",\"description\":\"Revisar el módulo\",\"dependencies\":[],\"acceptance_criteria\":[\"Tests correctos\"]}]},\"warnings\":[]}"); return 0; }
        if (command == "agora") {
            int separator = Array.IndexOf(args, "--");
            if (separator < 0 || !args.Contains("--json") || !args.Contains("--rounds")) return 8;
            string proposal = args[separator + 1];
            Console.Error.WriteLine("[agora] round 1/2 (opening positions) started...");
            Console.WriteLine(Json.Serialize(new {
                proposal = proposal,
                participants = new[] { "codex", "claude" },
                skipped_agents = new[] { new { agent = "antigravity", reason = "CLI not installed" } },
                rounds = new object[] {
                    new { round = 1, kind = "opening", contributions = new object[] {
                        new { round = 1, agent = "codex", succeeded = true, response = "Favorable con cambios: SQLite con WAL ofrece lecturas rápidas y sin servidor externo, siempre que aislemos las escrituras por sesión." },
                        new { round = 1, agent = "claude", succeeded = true, response = "Cautela: en carpetas sincronizadas con OneDrive, SQLite puede sufrir bloqueos de archivo. Propongo mantener caché efímera en target/ o %LOCALAPPDATA%." }
                    } },
                    new { round = 2, kind = "rebuttal", contributions = new object[] {
                        new { round = 2, agent = "codex", succeeded = true, response = "De acuerdo con Claude respecto a OneDrive: ubicar la base SQLite fuera de la carpeta sincronizada resuelve los bloqueos y conserva el rendimiento." },
                        new { round = 2, agent = "claude", succeeded = true, response = "Con esa ubicación local y esquema versionado, la propuesta es sólida y fácil de auditar." }
                    } }
                },
                synthesis = new { moderator = "codex", summary = "Consenso alcanzado: aprobar caché SQLite en modo WAL ubicada fuera de OneDrive (%LOCALAPPDATA%/Orchestra) con invalidación por hash de workspace." }
            }));
            return 0;
        }
        if (command == "run-plan") {
            var validated = (Dictionary<string, object>)Json.DeserializeObject(File.ReadAllText(args.Last()));
            var plan = (Dictionary<string, object>)validated["plan"];
            var task = (Dictionary<string, object>)((object[])plan["tasks"])[0];
            if (!args.Contains("--worktrees") || (string)task["sandbox"] != "read-only" || !args.Contains("--events")) return 9;
            Line(new { type = "plan_started", plan_id = Guid.NewGuid(), goal = "Objetivo de prueba", max_concurrency = 2,
                tasks = new[] { new { task_id = "t1", title = "Primera tarea", dependencies = new string[0] } } });
            Line(new { type = "task_attempt_started", task_id = "t1", attempt = 1 });
            Line(new { type = "task_agent_assigned", task_id = "t1", attempt = 1, agent = "codex" });
            var record = new { task_id = "t1", title = "Primera tarea", state = "completed", attempts = 1, assigned_agent = "codex", output = "Hecho", duration_ms = 10 };
            Line(new { type = "task_finished", record = record });
            Line(new { type = "plan_finished", plan_id = Guid.NewGuid(), succeeded = true, duration_ms = 10 });
            Line(new { type = "plan_report", report = new { succeeded = true, goal = "Objetivo de prueba", tasks = new[] { record } } });
            return 0;
        }
        if (command == "parallel") {
            int separator = Array.IndexOf(args, "--");
            var prompts = args.Skip(separator + 1).ToArray();
            int maxIndex = Array.IndexOf(args, "--max-per-agent");
            if (!args.Contains("--events") || prompts.Length != 2 || maxIndex < 0 || args[maxIndex + 1] != "1") return 10;
            Line(new { type = "plan_started", plan_id = Guid.NewGuid(), goal = "2 parallel conversations", max_concurrency = 2,
                tasks = new[] {
                    new { task_id = "c1", title = prompts[0], dependencies = new string[0] },
                    new { task_id = "c2", title = prompts[1], dependencies = new string[0] } } });
            string[] agents = { "codex", "claude" };
            string[] answers = { "Resumen listo", "Tests propuestos" };
            for (int i = 0; i < 2; i++) {
                Line(new { type = "task_attempt_started", task_id = "c" + (i + 1), attempt = 1 });
                Line(new { type = "task_agent_assigned", task_id = "c" + (i + 1), attempt = 1, agent = agents[i] });
            }
            for (int i = 0; i < 2; i++) {
                Line(new { type = "task_activity", task_id = "c" + (i + 1), @event = new { type = "text_delta", text = answers[i] } });
            }
            Thread.Sleep(1500);
            for (int i = 0; i < 2; i++) {
                Line(new { type = "task_activity", task_id = "c" + (i + 1), @event = new { type = "message_completed", text = answers[i] } });
                Line(new { type = "task_finished", record = new { task_id = "c" + (i + 1), title = prompts[i], state = "completed", attempts = 1, assigned_agent = agents[i], output = answers[i], session_id = Guid.NewGuid(), duration_ms = 1500 } });
                Thread.Sleep(300);
            }
            Line(new { type = "plan_finished", plan_id = Guid.NewGuid(), succeeded = true, duration_ms = 1800 });
            return 0;
        }
        if (command == "run") {
            int separator = Array.IndexOf(args, "--");
            string prompt = args[separator + 1];
            int sessionIdx = Array.IndexOf(args, "--session");
            string sessionId = sessionIdx >= 0 && sessionIdx + 1 < separator ? args[sessionIdx + 1] : "11111111-1111-1111-1111-111111111111";
            if (prompt == "segundo turno" && (sessionIdx < 0 || sessionId != "11111111-1111-1111-1111-111111111111")) return 11;
            if (prompt == "slow") {
                string project = Path.GetDirectoryName(Path.GetDirectoryName(args[1]));
                Process.Start(new ProcessStartInfo(System.Reflection.Assembly.GetExecutingAssembly().Location,
                    "--late-marker " + OrchestraDesktop.Quote(Path.Combine(project, "late.txt"))) { UseShellExecute = false, CreateNoWindow = true });
            }
            Event("text_delta", prompt == "slow" ? "ready" : prompt, sessionId);
            if (prompt == "slow") Thread.Sleep(15000);
            Event("message_completed", prompt, sessionId);
            Console.Error.WriteLine("fixture diagnostic");
            return 0;
        }
        return 3;
    }

    private static void Line(object message)
    {
        Console.WriteLine(Json.Serialize(message));
        Console.Out.Flush();
    }

    private static void Event(string type, string text, string sessionId)
    {
        Console.WriteLine(Json.Serialize(new { agent = "codex", session_id = sessionId, @event = new { type = type, text = text } }));
    }
}
