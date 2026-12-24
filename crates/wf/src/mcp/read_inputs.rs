use super::Server;
use crate::tool_answer::Answer;

impl Server<'_> {
    pub(super) fn read_inputs(&mut self) -> Answer {
        let scope = match self.unit_scope() {
            Ok(scope) => scope,
            Err(text) => return Answer::refused(format!("read_inputs {text}")),
        };
        let mut answer = Answer::ok(String::new());
        for gathered in &scope.ask.read_first {
            let relative = gathered.relative_path();
            let path = scope.workspace.join(&relative);
            if gathered.is_picture() {
                let told = format!(
                    "A picture, which this tool cannot show: open {} with the tool that reads files, and look at it.\n",
                    path.display()
                );
                answer.push_input(&relative.display().to_string(), &told, path);
                continue;
            }
            match std::fs::read_to_string(&path) {
                Ok(content) => {
                    answer.push_input(&relative.display().to_string(), &content, path);
                }
                Err(error) => {
                    return Answer::refused(format!("cannot read {}: {error}", path.display()));
                }
            }
        }
        answer
    }
}
