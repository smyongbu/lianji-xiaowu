using System.Net;
using System.Security.Cryptography;
using System.Text;
using System.Text.Json;

namespace BridgeRoom;

internal static class Program
{
    private const string Origin = "http://127.0.0.1:17891";
    private static readonly string Token = Convert.ToHexString(RandomNumberGenerator.GetBytes(32));
    private static readonly Dictionary<string, (string File, string Type)> Assets = new()
    {
        ["/"] = ("www/index.html", "text/html; charset=utf-8"),
        ["/style.css"] = ("www/style.css", "text/css; charset=utf-8"),
        ["/web.js"] = ("www/web.js", "text/javascript; charset=utf-8"),
        ["/medium.otf"] = ("SourceHanSansSC-Medium.otf", "font/otf"),
        ["/font.otf"] = ("SourceHanSansSC-Regular.otf", "font/otf")
    };

    private static async Task Main(string[] args)
    {
        try
        {
            if (args is ["--worker", var name] && name.StartsWith("bridge-room-") && Guid.TryParseExact(name[12..], "N", out _))
            {
                await Worker.Run(name);
                return;
            }
            if (args.Contains("--worker")) return;
            if (args.Contains("--desktop-dev"))
            {
                await DesktopWindow.Show("http://127.0.0.1:17895/");
                return;
            }
            using var server = new HttpListener();
            server.Prefixes.Add(Origin + "/");
            try { server.Start(); }
            catch (HttpListenerException e) when (e.ErrorCode is 183 or 32)
            {
                if (!args.Contains("--no-browser")) await DesktopWindow.Show(Origin + "/");
                return;
            }
            var controller = new Controller();
            Task? window = args.Contains("--no-browser") ? null : DesktopWindow.Show(Origin + "/");
            try
            {
                while (server.IsListening)
                {
                    var incoming = server.GetContextAsync();
                    if (window != null && await Task.WhenAny(window, incoming) == window)
                    {
                        // Closing the owning desktop window ends the listener and releases the room below.
                        server.Stop();
                        try { await incoming; }
                        catch (HttpListenerException) when (!server.IsListening) { }
                        break;
                    }
                    _ = Serve(await incoming, controller, server);
                }
            }
            catch (Exception) when (!server.IsListening) { }
            finally { await controller.Execute(new("stop")); }
        }
        catch (Exception error)
        {
            var folder = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData), "BridgeRoom");
            Directory.CreateDirectory(folder);
            await File.WriteAllTextAsync(Path.Combine(folder, "last-error.txt"), error.ToString());
            Environment.ExitCode = 1;
        }
    }

    private static async Task Serve(HttpListenerContext context, Controller controller, HttpListener server)
    {
        var request = context.Request;
        using var response = context.Response;
        response.Headers["Content-Security-Policy"] = "default-src 'self'; frame-ancestors 'none'; form-action 'none'; base-uri 'none'";
        response.Headers["X-Content-Type-Options"] = "nosniff";
        response.Headers["Cache-Control"] = "no-store";
        response.ContentType = "application/json; charset=utf-8";
        var path = request.Url!.AbsolutePath;
        bool quit = false;
        byte[] data;
        try
        {
            if (request.UserHostName != "127.0.0.1:17891") throw new UnauthorizedAccessException();
            if (request.HttpMethod == "GET" && Assets.TryGetValue(path, out var asset))
            {
                string file = Path.Combine(AppContext.BaseDirectory, asset.File);
                response.ContentType = asset.Type;
                if (path == "/") data = Encoding.UTF8.GetBytes((await File.ReadAllTextAsync(file)).Replace("__BRIDGE_TOKEN__", Token));
                else
                {
                    data = await File.ReadAllBytesAsync(file);
                    if (asset.Type == "font/otf") response.Headers["Cache-Control"] = "private, max-age=86400";
                }
            }
            else
            {
                if (request.Headers["X-Bridge-Token"] != Token) throw new UnauthorizedAccessException();
                if (path == "/api/action" && request.HttpMethod == "POST")
                {
                    if (request.Headers["Origin"] != Origin) throw new UnauthorizedAccessException();
                    if (request.ContentLength64 is <= 0 or > 2048) throw new ArgumentException("请求长度无效。");
                    using var timeout = new CancellationTokenSource(TimeSpan.FromSeconds(5));
                    var cmd = await JsonSerializer.DeserializeAsync<Command>(request.InputStream, Protocol.Json, timeout.Token)
                        ?? throw new ArgumentException("请求内容无效。");
                    await controller.Execute(cmd);
                    quit = cmd.Action == "quit";
                }
                else if (path != "/api/status" || request.HttpMethod != "GET")
                    throw new ArgumentException("请求无效。");
                data = JsonSerializer.SerializeToUtf8Bytes(controller.Status(), Protocol.Json);
            }
        }
        catch (Exception e)
        {
            bool forbidden = e is UnauthorizedAccessException;
            response.StatusCode = forbidden ? 403 : 400;
            response.ContentType = "application/json; charset=utf-8";
            data = JsonSerializer.SerializeToUtf8Bytes(new { error = forbidden ? "请刷新本地页面。" : e.Message });
        }
        try
        {
            response.ContentLength64 = data.Length;
            await response.OutputStream.WriteAsync(data);
            response.Close();
        }
        catch (Exception e) when (e is HttpListenerException or IOException or ObjectDisposedException) { }
        finally { if (quit) server.Stop(); }
    }
}
