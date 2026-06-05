import java.io.BufferedReader;
import java.io.PrintWriter;
import java.net.Socket;
import java.nio.file.FileSystems;
import java.nio.file.Files;
import java.nio.file.Path;
import java.nio.file.Paths;
import java.nio.file.StandardOpenOption;
import java.nio.file.WatchKey;
import java.nio.file.WatchService;

import static java.nio.file.StandardWatchEventKinds.ENTRY_CREATE;
import static java.nio.file.StandardWatchEventKinds.ENTRY_MODIFY;

public class Philosopher {
	private static final String TABLE_HOST = "table";
	private static final int TABLE_PORT = 9000;
	private static final Path SYNC_DIR = Paths.get("/sync");
	private static final Path START_FILE = Paths.get("/sync/start");

	private static void waitForStart() throws Exception {
		WatchKey key;
		WatchService watcher;

		if (Files.exists(START_FILE))
			return;

		watcher = FileSystems.getDefault().newWatchService();
		try {
			SYNC_DIR.register(watcher, ENTRY_CREATE, ENTRY_MODIFY);
			while (!Files.exists(START_FILE)) {
				key = watcher.take();
				key.reset();
			}
		} finally {
			watcher.close();
		}
	}

	public static void main(String[] args) throws Exception {
		if (args.length < 1) {
			System.err.println("Usage: Philosopher <id>");
			System.exit(1);
		}
		int id = Integer.parseInt(args[0]);

		Files.createDirectories(SYNC_DIR);
		Files.writeString(SYNC_DIR.resolve("phil" + id + "-ready"), "ready\n",
		    StandardOpenOption.CREATE,
		    StandardOpenOption.TRUNCATE_EXISTING);

		waitForStart();

		Socket socket = new Socket(TABLE_HOST, TABLE_PORT);

		PrintWriter out = new PrintWriter(socket.getOutputStream(), true);
		BufferedReader in = new BufferedReader(
		    new java.io.InputStreamReader(socket.getInputStream()));

		while (true) {
			out.println("EAT " + id);
			String response = in.readLine();
			if (response == null)
				break;

			if (response.equals("GRANTED")) {
				out.println("DONE " + id);
			} else if (response.equals("COMPLETE")) {
				break;
			}
		}

		System.out.println("PHILOSOPHER_DONE id=" + id);
		socket.close();
	}
}
