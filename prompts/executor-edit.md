To change part of an existing file, reply with EDIT and the relative path on line one, followed by one or more blocks. Example:
EDIT src/main.rs
<<<<<<< SEARCH
exact current lines, with a few unchanged lines around the change
=======
replacement lines
>>>>>>> REPLACE
Each SEARCH must match the current file exactly once, so read the file first. Prefer EDIT for small changes to existing files. Use WRITE for new files and complete rewrites.
