import java.io.BufferedReader;
import java.io.IOException;
import java.io.InputStreamReader;
import java.io.PrintWriter;
import java.net.ServerSocket;
import java.net.Socket;
import java.nio.file.Files;
import java.nio.file.Path;
import java.nio.file.Paths;
import java.nio.file.StandardOpenOption;
import java.util.ArrayList;
import java.util.Iterator;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;

public class Table {
	private static final int NUM_PHILOSOPHERS = 5;
	private static final int TARGET_EATS = 20;
	private static final int PORT = 9000;
	private static final Path SYNC_DIR = Paths.get("/sync");
	private static final Path READY_FILE = SYNC_DIR.resolve("table-ready");

	private final boolean[] forks = new boolean[NUM_PHILOSOPHERS];
	private int eatCount = 0;
	private boolean complete = false;
	private final List<PrintWriter> clients = new ArrayList<>();
	private final LinkedHashMap<Integer, PrintWriter> waiters =
	    new LinkedHashMap<>();

	public static void main(String[] args) throws Exception {
		new Table().run();
	}

	private void run() throws Exception {
		Files.createDirectories(SYNC_DIR);
		ServerSocket server = new ServerSocket(PORT);
		Files.writeString(READY_FILE, "ready\n",
		    StandardOpenOption.CREATE,
		    StandardOpenOption.TRUNCATE_EXISTING);
		System.out.println("table-ready port=" + PORT);

		Thread acceptThread = new Thread(() -> {
			while (!isComplete()) {
				try {
					Socket client = server.accept();
					new Thread(new ClientHandler(client)).start();
				} catch (IOException e) {
					break;
				}
			}
		});
		acceptThread.start();

		waitForCompletion();
		server.close();
		acceptThread.join();
	}

	private synchronized void waitForCompletion() throws InterruptedException {
		while (!complete)
			wait();
	}

	private synchronized void addClient(PrintWriter out) {
		clients.add(out);
	}

	private synchronized void removeClient(PrintWriter out) {
		clients.remove(out);
	}

	private synchronized void removeWaiter(int id, PrintWriter out) {
		if (waiters.get(id) == out)
			waiters.remove(id);
	}

	private void broadcastComplete() {
		for (PrintWriter client : new ArrayList<>(clients))
			client.println("COMPLETE");
		waiters.clear();
	}

	private void maybeComplete() {
		if (eatCount < TARGET_EATS)
			return;

		setComplete();
		System.out.println("SIMULATION_COMPLETE");
		broadcastComplete();
	}

	private void grant(int id, PrintWriter out) {
		int left = id;
		int right = (id + 1) % NUM_PHILOSOPHERS;

		forks[left] = true;
		forks[right] = true;
		eatCount++;
		System.out.println("PHILOSOPHER " + id + " ATE count=" + eatCount);
		out.println("GRANTED");
		maybeComplete();
	}

	private void grantWaiters() {
		Iterator<Map.Entry<Integer, PrintWriter>> it;
		Map.Entry<Integer, PrintWriter> entry;
		int id;
		int left;
		int right;

		it = waiters.entrySet().iterator();
		while (!complete && it.hasNext()) {
			entry = it.next();
			id = entry.getKey();
			left = id;
			right = (id + 1) % NUM_PHILOSOPHERS;
			if (forks[left] || forks[right])
				continue;

			it.remove();
			grant(id, entry.getValue());
		}
	}

	private synchronized void handleRequest(int id, PrintWriter out) {
		int left;
		int right;

		left = id;
		right = (id + 1) % NUM_PHILOSOPHERS;

		if (eatCount >= TARGET_EATS) {
			out.println("COMPLETE");
			return;
		}

		if (!forks[left] && !forks[right]) {
			grant(id, out);
		} else {
			waiters.putIfAbsent(id, out);
		}
	}

	private synchronized void handleDone(int id) {
		int left = id;
		int right = (id + 1) % NUM_PHILOSOPHERS;
		forks[left] = false;
		forks[right] = false;
		grantWaiters();
	}

	private synchronized boolean isComplete() {
		return complete;
	}

	private synchronized void setComplete() {
		complete = true;
		notifyAll();
	}

	private class ClientHandler implements Runnable {
		private final Socket socket;
		private int id = -1;
		private PrintWriter out;

		ClientHandler(Socket socket) {
			this.socket = socket;
		}

		public void run() {
			try {
				out = new PrintWriter(socket.getOutputStream(), true);
				BufferedReader in = new BufferedReader(
				    new InputStreamReader(socket.getInputStream()));
				addClient(out);

				String line;
				while ((line = in.readLine()) != null) {
					String[] parts = line.split(" ");
					if (parts[0].equals("EAT")) {
						id = Integer.parseInt(parts[1]);
						handleRequest(id, out);
					} else if (parts[0].equals("DONE")) {
						id = Integer.parseInt(parts[1]);
						handleDone(id);
					}
				}
			} catch (IOException e) {
				// ignore
			} finally {
				if (out != null)
					removeClient(out);
				if (id >= 0)
					removeWaiter(id, out);
				try {
					socket.close();
				} catch (IOException e) {
				}
			}
		}
	}
}
