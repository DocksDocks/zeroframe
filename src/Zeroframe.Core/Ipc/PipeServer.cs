namespace Zeroframe.Core.Ipc;

/// <summary>One client connection on the service's side: hello within <see cref="PipeServerPolicy.HelloTimeout"/>, then answers.</summary>
public static class PipeServer
{
    /// <summary>
    /// Serves one connected client until it says bye, closes the pipe, or breaks the protocol or a rule (the last answer is
    /// an error that says why). The client is identified after its first message, once Windows has its token. Nothing a client
    /// sends faults the task: only the pipe's own IOException or the cancellation ends it with an exception.
    /// </summary>
    /// <param name="identify">Who the client is, from Windows (<c>WindowsPipeClients.Identify</c>); throws when it can't say.</param>
    public static async Task ServeAsync(Stream stream, Func<PipeClient> identify, PipeDispatcher dispatcher, CancellationToken cancellation)
    {
        ClientMessage? message;
        using (var hello = CancellationTokenSource.CreateLinkedTokenSource(cancellation))
        {
            hello.CancelAfter(PipeServerPolicy.HelloTimeout);
            try
            {
                message = await FrameCodec.ReadAsync(stream, IpcJson.Default.ClientMessage, hello.Token).ConfigureAwait(false);
            }
            catch (OperationCanceledException) when (!cancellation.IsCancellationRequested)
            {
                await Send(stream, new ServiceMessage.Error(IpcProtocol.Errors.Timeout, "No hello in time."), cancellation).ConfigureAwait(false);
                return;
            }
            catch (FrameException e)
            {
                await Send(stream, new ServiceMessage.Error(IpcProtocol.Errors.BadMessage, e.Message), cancellation).ConfigureAwait(false);
                return;
            }
        }
        if (message is null)
            return;

        PipeClient client;
        try
        {
            client = identify();
        }
        catch (Exception e) when (e is not OutOfMemoryException)
        {
            dispatcher.Log("Pipe: can't identify a client: " + e.Message);
            await Send(stream, new ServiceMessage.Error(IpcProtocol.Errors.Denied, "Windows can't say who you are."), cancellation).ConfigureAwait(false);
            return;
        }

        using var connection = dispatcher.Connect(client);
        while (true)
        {
            IReadOnlyList<ServiceMessage> answers;
            try
            {
                answers = connection.Handle(message);
            }
            catch (Exception e) when (e is not OutOfMemoryException)
            {
                // The service failed answering (reading who the console's user is, or its status): this client gets an error
                // and is closed, and the server goes on serving the others.
                dispatcher.Log($"Pipe: {message.GetType().Name} of {client.Sid} (pid {client.ProcessId}) failed: {e.Message}");
                connection.Dispose();
                await Send(stream, new ServiceMessage.Error(IpcProtocol.Errors.Denied, "The service couldn't answer that; connect again."),
                    cancellation).ConfigureAwait(false);
                return;
            }
            foreach (var answer in answers)
                await Send(stream, answer, cancellation).ConfigureAwait(false);
            if (connection.Closed)
                return;
            try
            {
                message = await FrameCodec.ReadAsync(stream, IpcJson.Default.ClientMessage, cancellation).ConfigureAwait(false);
            }
            catch (FrameException e)
            {
                foreach (var answer in connection.Refuse(e))
                    await Send(stream, answer, cancellation).ConfigureAwait(false);
                return;
            }
            if (message is null)
                return;
        }
    }

    private static ValueTask Send(Stream stream, ServiceMessage message, CancellationToken cancellation) =>
        FrameCodec.WriteAsync(stream, message, IpcJson.Default.ServiceMessage, cancellation);
}
