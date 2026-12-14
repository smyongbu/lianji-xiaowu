using Microsoft.Web.WebView2.Core;
using Microsoft.Web.WebView2.WinForms;

namespace BridgeRoom;

internal static class DesktopWindow
{
    public static Task Show(string address)
    {
        var closed = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
        var thread = new Thread(() =>
        {
            Application.SetHighDpiMode(HighDpiMode.PerMonitorV2);
            using var window = new Form
            {
                Text = "WGL2Bridge · 局域网联机",
                StartPosition = FormStartPosition.CenterScreen,
                ClientSize = new Size(448, 370),
                MinimumSize = new Size(350, 290),
                AutoScaleMode = AutoScaleMode.Dpi
            };
            var view = new WebView2 { Dock = DockStyle.Fill };
            window.Controls.Add(view);
            window.Shown += async (_, _) =>
            {
                try
                {
                    var folder = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData), "BridgeRoom", "WebView2");
                    await view.EnsureCoreWebView2Async(await CoreWebView2Environment.CreateAsync(userDataFolder: folder));
                    var origin = new Uri(address).GetLeftPart(UriPartial.Authority);
                    view.CoreWebView2.NavigationStarting += (_, request) =>
                        request.Cancel = !Uri.TryCreate(request.Uri, UriKind.Absolute, out var target) ||
                            target.GetLeftPart(UriPartial.Authority) != origin;
                    view.CoreWebView2.NewWindowRequested += (_, request) => request.Handled = true;
                    view.CoreWebView2.WebMessageReceived += (_, message) =>
                    {
                        if (message.Source != view.Source?.AbsoluteUri ||
                            !int.TryParse(message.WebMessageAsJson, out int height) ||
                            height < 160 || height > 1200 ||
                            window.WindowState != FormWindowState.Normal) return;

                        int frame = window.Height - window.ClientSize.Height;
                        int maximum = Screen.FromControl(window).WorkingArea.Height - frame;
                        int minimum = Math.Min(window.MinimumSize.Height - frame, maximum);
                        int pixels = (int)Math.Ceiling(height * window.DeviceDpi / 96.0);
                        int minimumWidth = Math.Min(Screen.FromControl(window).WorkingArea.Width - (window.Width - window.ClientSize.Width),
                            (int)Math.Ceiling(448 * window.DeviceDpi / 96.0));
                        window.ClientSize = new Size(Math.Max(window.ClientSize.Width, minimumWidth), Math.Clamp(pixels, minimum, maximum));
                    };
                    view.Source = new Uri(address);
                }
                catch (Exception error)
                {
                    if (window.IsDisposed) return;
                    window.Controls.Remove(view);
                    view.Dispose();
                    window.Controls.Add(new Label { Dock = DockStyle.Fill, Text = "无法加载联机界面。请检查 WebView2 运行时。\r\n" + error.Message });
                }
            };
            Application.Run(window);
            closed.TrySetResult();
        });
        thread.SetApartmentState(ApartmentState.STA);
        thread.IsBackground = true;
        thread.Start();
        return closed.Task;
    }
}
