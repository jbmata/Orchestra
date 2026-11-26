using System;
using System.IO;
using System.Text;
using System.Threading;
using System.Threading.Tasks;
using System.Web.Script.Serialization;
using Windows.Data.Pdf;
using Windows.Foundation;
using Windows.Storage;
using Windows.Storage.Streams;

internal static class PdfRenderer
{
    private static int Main(string[] args)
    {
        if (args.Length != 3) return 2;
        Console.OutputEncoding = new UTF8Encoding(false);
        object result;
        try {
            uint count = Render(args[0], UInt32.Parse(args[1]), args[2]).GetAwaiter().GetResult();
            result = new { succeeded = true, page_count = count };
        } catch (Exception error) { result = new { succeeded = false, error = error.Message }; }
        Console.WriteLine(new JavaScriptSerializer().Serialize(result));
        Console.Out.Flush();
        // WinRT PDF teardown hangs on this system. The parent releases this worker's Job Object after reading the result.
        Thread.Sleep(Timeout.Infinite);
        return 0;
    }

    private static async Task<uint> Render(string path, uint index, string output)
    {
        if (path.StartsWith(@"\\?\UNC\", StringComparison.OrdinalIgnoreCase)) path = @"\\" + path.Substring(8);
        else if (path.StartsWith(@"\\?\", StringComparison.Ordinal)) path = path.Substring(4);
        byte[] pdfBytes = File.ReadAllBytes(path);
        using (var pdfStream = new InMemoryRandomAccessStream()) {
            using (var writer = new DataWriter(pdfStream.GetOutputStreamAt(0))) {
                writer.WriteBytes(pdfBytes);
                await Wait(writer.StoreAsync());
                writer.DetachStream();
            }
            pdfStream.Seek(0);
            var pdf = await Wait(PdfDocument.LoadFromStreamAsync(pdfStream));
            using (var page = pdf.GetPage(index))
            using (var stream = new InMemoryRandomAccessStream()) {
                var action = page.RenderToStreamAsync(stream, new PdfPageRenderOptions { DestinationWidth = 1600 });
                try { while (action.Status == AsyncStatus.Started) await Task.Delay(15); action.GetResults(); }
                finally { action.Close(); }
                using (var reader = new DataReader(stream.GetInputStreamAt(0))) {
                    await Wait(reader.LoadAsync((uint)stream.Size));
                    var bytes = new byte[stream.Size]; reader.ReadBytes(bytes); File.WriteAllBytes(output, bytes);
                }
            }
            return pdf.PageCount;
        }
    }

    private static async Task<T> Wait<T>(IAsyncOperation<T> operation)
    {
        try { while (operation.Status == AsyncStatus.Started) await Task.Delay(15); return operation.GetResults(); }
        finally { operation.Close(); }
    }
}
