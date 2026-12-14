import gdb

# Taken from arch/x86/include/asm/boot.h
BOOT_STACK_SIZE = 0x4000

class StackWindow:
	def __init__(self, tui_window):
		# Initialize fields
		self._tui_window = tui_window 
		self._tui_window.title = 'Stack'
		self.stack_size = BOOT_STACK_SIZE
		self.rsi = self.cursor = None

		# Register event listeners
		gdb.events.before_prompt.connect(self._on_before_prompt)

	def _on_before_prompt(self):
		self.rsi = gdb.parse_and_eval("$rsi")

		if self.cursor is None or self.cursor.type.code == gdb.TYPE_CODE_VOID:
			self.cursor = self.rsi

		self.render()

	# TuiWindow override
	def render(self):
		self._tui_window.title = 'Stack'

		self._tui_window.erase()

		inferiors = gdb.inferiors()
		assert(len(inferiors) <= 1, "StackWindow currently only supports at most 1 inferior")
		inferior = inferiors[0]

		for addr in reversed(range(
			self.cursor - min(self._tui_window.height - 1, BOOT_STACK_SIZE),
			self.cursor + 1
		)):
			value_at_addr: str = inferior.read_memory(addr, 1).hex()
			line = f"{addr:#018x} │ 0x{value_at_addr}"

			if addr == self.rsi:
				line += "*"
			else:
				line += " "

			if addr == self.cursor:
				line += " <=="

			self._tui_window.write(f"{line}\n")

	# TuiWindow override
	def close(self):
		pass

	# TuiWindow override
	def hscroll(self, num):
		pass

	# TuiWindow override
	def vscroll(self, num):
		# Underflow
		if self.cursor + num > self.rsi:
			return
		# Overflow
		if self.cursor + num < self.rsi - BOOT_STACK_SIZE:
			return

		self.cursor += num
		self.render()

	def click(self, x, y, button):
		pass	

gdb.register_window_type('stack', StackWindow)
